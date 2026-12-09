#!/bin/sh
# Runs rust/'s tests, Docker-gated ones included, under cargo-nextest against one shared PostgreSQL
# server, then the doctests nextest does not run. Arguments are cargo package selectors
# (`--workspace` or `--package NAME ...`).
#
# The server gets the testcontainers cleanup labels, and the EXIT trap removes it on success,
# failure and interrupt. Fixtures that stop, pause or network their database still start their
# own container (PostgresTestOptions::with_own_container).
set -eu

repository_root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$repository_root"

postgres_image="postgres:18.7-alpine@sha256:b6972e1115a4ff8eba5d7f7d19184926d1e16d7d1136ae1e1a7ebf286da0f015"
postgres_ready_attempts=120
# The tests mostly wait on containers, so the thread count does not follow the core grant.
test_threads=${BAUKIT_RUST_TEST_THREADS:-8}

nextest_pin=$(sed -n 's/^"cargo:cargo-nextest" = "\([^"]*\)"$/\1/p' mise.toml)
nextest_version=$(cargo nextest --version 2>/dev/null | sed -n 's/^cargo-nextest \([^ ]*\).*/\1/p')
if [ "$nextest_version" != "$nextest_pin" ]; then
  echo "rust-tests: needs cargo-nextest $nextest_pin from mise.toml, found '${nextest_version:-none}'" >&2
  exit 1
fi

container=
trap '[ -z "$container" ] || docker rm --force --volumes "$container" >/dev/null 2>&1 || true' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

container=$(docker run --detach \
  --label dev.baukit.test=true \
  --label "dev.baukit.test.pid=$$" \
  --label "dev.baukit.test.started-at=$(date +%s)" \
  --label dev.baukit.test.binary=rust-tests.sh \
  --label "dev.baukit.test.pid-ns=$(readlink /proc/self/ns/pid 2>/dev/null || true)" \
  --label "dev.baukit.test.host=$(uname -n)" \
  --env POSTGRES_PASSWORD=postgres \
  --publish 127.0.0.1::5432 \
  "$postgres_image" \
  -c max_connections=2000 -c fsync=off -c synchronous_commit=off -c full_page_writes=off)

attempt=0
until docker exec "$container" pg_isready --host 127.0.0.1 --username postgres >/dev/null 2>&1; do
  attempt=$((attempt + 1))
  if [ "$attempt" -ge "$postgres_ready_attempts" ]; then
    echo "rust-tests: the shared PostgreSQL server never became ready" >&2
    docker logs "$container" >&2 || true
    exit 1
  fi
  sleep 1
done
port=$(docker port "$container" 5432/tcp | sed -n '1s/.*://p')
BAUKIT_TEST_POSTGRES_SERVER_URL="postgres://postgres:postgres@127.0.0.1:$port/postgres"
export BAUKIT_TEST_POSTGRES_SERVER_URL

status=0
cargo nextest run --manifest-path rust/Cargo.toml --profile gate "$@" \
  --run-ignored all --test-threads "$test_threads" || status=$?

if [ -n "${BAUKIT_GATE_TEST_REPORT_DIR:-}" ]; then
  target_directory=$(cargo metadata --manifest-path rust/Cargo.toml --format-version 1 --no-deps |
    python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')
  cp "$target_directory/nextest/gate/junit.xml" "$BAUKIT_GATE_TEST_REPORT_DIR/rust-tests.xml" || status=1
fi

cargo test --manifest-path rust/Cargo.toml "$@" --doc -- --include-ignored || status=1
exit "$status"
