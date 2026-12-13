#!/bin/sh
# Runs rust/'s tests, Docker-gated ones included, under cargo-nextest against one shared PostgreSQL
# server, then the doctests nextest does not run. Arguments are cargo package selectors
# (`--workspace` or `--package NAME ...`).
#
# The server gets the testcontainers cleanup labels, and the EXIT trap removes it on success,
# failure and interrupt. Fixtures that stop, pause or network their database still start their
# own container (PostgresTestOptions::with_own_container).
set -eu

# The tests run gate scripts of their own, which must not write into this step's counts.
counts_file=${BAUKIT_GATE_COUNTS:-}
unset BAUKIT_GATE_COUNTS

repository_root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$repository_root"

# The tests mostly wait on containers, so the thread count does not follow the core grant.
test_threads=${BAUKIT_RUST_TEST_THREADS:-8}

# shellcheck source=scripts/nextest-postgres.sh
. scripts/nextest-postgres.sh
# shellcheck source=scripts/insta-snapshots.sh
. scripts/insta-snapshots.sh
# shellcheck source=scripts/gate-count.sh
. scripts/gate-count.sh
require_pinned_nextest rust-tests

metadata=$(cargo metadata --manifest-path rust/Cargo.toml --format-version 1 --no-deps)
features=$(printf '%s' "$metadata" | python3 scripts/rust-test-features.py "$@")

trap 'remove_shared_postgres; insta_end' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
start_shared_postgres rust-tests.sh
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
exit "$status"
