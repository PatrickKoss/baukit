#!/bin/sh
# Runs rust/'s tests, Docker-gated ones included, under cargo-nextest against shared PostgreSQL,
# Redis and Keycloak servers, then the doctests nextest does not run. Arguments are cargo package
# selectors (`--workspace` or `--package NAME ...`).
#
# Shared containers get the testcontainers cleanup labels, and the EXIT trap removes them on
# success, failure and interrupt. Fixtures that stop, pause, reconfigure or network their server
# still start their own container (`with_own_container`).
set -eu

# The tests run gate scripts of their own, which must not write into this step's counts.
counts_file=${BAUKIT_GATE_COUNTS:-}
unset BAUKIT_GATE_COUNTS

repository_root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$repository_root"

# The tests mostly wait on containers, so the thread count does not follow the core grant.
test_threads=${BAUKIT_RUST_TEST_THREADS:-8}

# shellcheck source=scripts/own-session.sh
. scripts/own-session.sh
# shellcheck source=scripts/nextest-postgres.sh
. scripts/nextest-postgres.sh
# shellcheck source=scripts/nextest-redis.sh
. scripts/nextest-redis.sh
# shellcheck source=scripts/nextest-keycloak.sh
. scripts/nextest-keycloak.sh
# shellcheck source=scripts/insta-snapshots.sh
. scripts/insta-snapshots.sh
# shellcheck source=scripts/gate-count.sh
. scripts/gate-count.sh
require_pinned_nextest rust-tests

selection_needs_package() {
  target_list=$1
  shift
  has_package_flag=0
  expect_package=0
  for arg in "$@"; do
    if [ "$expect_package" -eq 1 ]; then
      expect_package=0
      case " $target_list " in
        *" $arg "*) return 0 ;;
      esac
      continue
    fi
    case "$arg" in
      --workspace)
        return 0
        ;;
      -p|--package)
        has_package_flag=1
        expect_package=1
        ;;
      --package=*)
        has_package_flag=1
        pkg=${arg#--package=}
        case " $target_list " in
          *" $pkg "*) return 0 ;;
        esac
        ;;
      -p=*)
        has_package_flag=1
        pkg=${arg#-p=}
        case " $target_list " in
          *" $pkg "*) return 0 ;;
        esac
        ;;
    esac
  done
  [ "$has_package_flag" -eq 0 ]
}

metadata=$(cargo metadata --manifest-path rust/Cargo.toml --format-version 1 --no-deps)
features=$(printf '%s' "$metadata" | python3 scripts/rust-test-features.py "$@")

pg_pid=
redis_pid=
kc_pid=
shared_env_dir=

# dash drops a signal that reaches a new child before it reset its traps, so a stop writes this file
# first and each child looks for it, see
# https://git.kernel.org/pub/scm/utils/dash/dash.git/tree/src/trap.c?h=v0.5.12#n94
exit_if_stopping() {
  [ ! -e "$shared_env_dir/stop" ] || exit 143
}
clean_up() {
  trap '' HUP INT TERM
  [ -z "$shared_env_dir" ] || echo stopping >"$shared_env_dir/stop" || true
  for starting_pid in $pg_pid $redis_pid $kc_pid; do
    kill "$starting_pid" 2>/dev/null || true
  done
  # A background job ignores SIGINT, so its `docker run` can create the container after a removal.
  wait || true
  remove_shared_postgres
  remove_shared_redis
  remove_shared_keycloak
  [ -z "$shared_env_dir" ] || rm -rf "$shared_env_dir"
  insta_end
}
clean_up_and_exit() {
  clean_up
  trap - EXIT
  exit "$1"
}
trap clean_up EXIT
trap 'clean_up_and_exit 129' HUP
trap 'clean_up_and_exit 130' INT
trap 'clean_up_and_exit 143' TERM

run_id="baukit-rust-tests-$$-$(od -An -N4 -tx1 /dev/urandom | tr -d '[:space:]')"
shared_env_dir=$(mktemp -d)
shared_postgres_container="${run_id}-postgres"
if selection_needs_package "baukit-auth baukit-ratelimit baukit-test" "$@"; then
  shared_redis_container="${run_id}-redis"
fi
if selection_needs_package "baukit-auth baukit-erasure baukit-mcp baukit-test" "$@"; then
  shared_keycloak_container="${run_id}-keycloak"
fi

(
  trap 'exit 143' TERM
  exit_if_stopping
  start_shared_postgres rust-tests.sh "$shared_postgres_container"
  printf "BAUKIT_TEST_POSTGRES_SERVER_URL='%s'\nexport BAUKIT_TEST_POSTGRES_SERVER_URL\n" \
    "$BAUKIT_TEST_POSTGRES_SERVER_URL" >"$shared_env_dir/postgres.env"
) &
pg_pid=$!

if [ -n "$shared_redis_container" ]; then
  (
    trap 'exit 143' TERM
    exit_if_stopping
    start_shared_redis rust-tests.sh "$shared_redis_container"
    printf "BAUKIT_TEST_REDIS_URL='%s'\nexport BAUKIT_TEST_REDIS_URL\n" \
      "$BAUKIT_TEST_REDIS_URL" >"$shared_env_dir/redis.env"
  ) &
  redis_pid=$!
else
  unset BAUKIT_TEST_REDIS_URL
fi

if [ -n "$shared_keycloak_container" ]; then
  (
    trap 'exit 143' TERM
    exit_if_stopping
    start_shared_keycloak rust-tests.sh "$shared_keycloak_container"
    printf "BAUKIT_TEST_KEYCLOAK_URL='%s'\nexport BAUKIT_TEST_KEYCLOAK_URL\n" \
      "$BAUKIT_TEST_KEYCLOAK_URL" >"$shared_env_dir/keycloak.env"
    printf "BAUKIT_TEST_KEYCLOAK_ADMIN_USERNAME='%s'\nexport BAUKIT_TEST_KEYCLOAK_ADMIN_USERNAME\n" \
      "$BAUKIT_TEST_KEYCLOAK_ADMIN_USERNAME" >>"$shared_env_dir/keycloak.env"
    printf "BAUKIT_TEST_KEYCLOAK_ADMIN_PASSWORD='%s'\nexport BAUKIT_TEST_KEYCLOAK_ADMIN_PASSWORD\n" \
      "$BAUKIT_TEST_KEYCLOAK_ADMIN_PASSWORD" >>"$shared_env_dir/keycloak.env"
  ) &
  kc_pid=$!
else
  unset BAUKIT_TEST_KEYCLOAK_URL BAUKIT_TEST_KEYCLOAK_ADMIN_USERNAME BAUKIT_TEST_KEYCLOAK_ADMIN_PASSWORD
fi

wait "$pg_pid" || exit $?
pg_pid=
if [ -n "$redis_pid" ]; then
  wait "$redis_pid" || exit $?
  redis_pid=
fi
if [ -n "$kc_pid" ]; then
  wait "$kc_pid" || exit $?
  kc_pid=
fi

# shellcheck source=/dev/null
. "$shared_env_dir/postgres.env"
if [ -n "$shared_redis_container" ]; then
  # shellcheck source=/dev/null
  . "$shared_env_dir/redis.env"
fi
if [ -n "$shared_keycloak_container" ]; then
  # shellcheck source=/dev/null
  . "$shared_env_dir/keycloak.env"
fi

insta_begin

status=0
cargo nextest run --manifest-path rust/Cargo.toml --profile gate "$@" \
  --features "$features" \
  --run-ignored all --test-threads "$test_threads" || status=$?

target_directory=$(printf '%s' "$metadata" |
  python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')
junit="$target_directory/nextest/gate/junit.xml"
if [ -n "${BAUKIT_GATE_TEST_REPORT_DIR:-}" ]; then
  cp "$junit" "$BAUKIT_GATE_TEST_REPORT_DIR/rust-tests.xml" || status=1
fi
gate_count "$counts_file" junit "$junit" || status=1

cargo test --manifest-path rust/Cargo.toml "$@" --features "$features" --doc -- --include-ignored || status=1
# Only a whole-workspace run reads every snapshot.
if [ "$*" = --workspace ]; then
  insta_reject_unreferenced rust-tests "${BAUKIT_INSTA_SNAPSHOT_ROOT:-rust}" || status=1
fi
clean_up_and_exit "$status"
