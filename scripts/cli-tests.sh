#!/bin/sh
# Runs cli/'s tests, Docker-gated ones included, under cargo-nextest so the gate gets a per-test
# JUnit report, then the doctests nextest does not run. Arguments go to `cargo nextest run`.
set -eu

repository_root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$repository_root"

nextest_pin=$(sed -n 's/^"cargo:cargo-nextest" = "\([^"]*\)"$/\1/p' mise.toml)
nextest_version=$(cargo nextest --version 2>/dev/null | sed -n 's/^cargo-nextest \([^ ]*\).*/\1/p')
if [ "$nextest_version" != "$nextest_pin" ]; then
  echo "cli-tests: needs cargo-nextest $nextest_pin from mise.toml, found '${nextest_version:-none}'" >&2
  exit 1
fi

# shellcheck source=scripts/insta-snapshots.sh
. scripts/insta-snapshots.sh
trap insta_end EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
insta_begin

status=0
cargo nextest run --manifest-path cli/Cargo.toml --profile gate --run-ignored all "$@" || status=$?

if [ -n "${BAUKIT_GATE_TEST_REPORT_DIR:-}" ]; then
  target_directory=$(cargo metadata --manifest-path cli/Cargo.toml --format-version 1 --no-deps |
    python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')
  cp "$target_directory/nextest/gate/junit.xml" "$BAUKIT_GATE_TEST_REPORT_DIR/cli-tests.xml" || status=1
fi

cargo test --manifest-path cli/Cargo.toml --doc -- --include-ignored || status=1
# The caller sets BAUKIT_INSTA_UNREFERENCED=reject when its filter runs every snapshot test.
if [ "${BAUKIT_INSTA_UNREFERENCED:-}" = reject ]; then
  insta_reject_unreferenced cli-tests "${BAUKIT_INSTA_SNAPSHOT_ROOT:-cli}" || status=1
fi
exit "$status"
