#!/bin/sh
# Runs the previous release's store tests against HEAD's schema, so a migration that breaks the
# binaries still running during a rollout fails CI (F-58, G-06).
#
# The release's tests build their own databases from the release's migration files. So
# check-migrations.py first adds the migrations written since the release to the files in the
# release's checkout. With no such migration the release has already passed these tests.
#
# The tests to run are `[old_binary] tests` in rust/migrations.toml, as `crate:test-target` pairs.
# An empty list fails. `[[old_binary.test_setup]]` changes how the tests of one release set up their
# database, where only the test and no binary depends on it.
set -eu

repository_root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$repository_root"
# shellcheck source=scripts/own-session.sh
. scripts/own-session.sh
# shellcheck source=scripts/nextest-postgres.sh
. scripts/nextest-postgres.sh

count() {
  [ -z "${BAUKIT_GATE_COUNTS:-}" ] || echo "$1" >>"$BAUKIT_GATE_COUNTS"
}

tests=$(python3 -c '
import tomllib
data = tomllib.load(open("rust/migrations.toml", "rb"))
print(" ".join(data.get("old_binary", {}).get("tests", [])))
')
if [ -z "$tests" ]; then
  echo "migrations-old-binary: rust/migrations.toml lists no [old_binary] tests, so nothing checks the previous release against HEAD's schema" >&2
  exit 1
fi

previous=$(git describe --tags --abbrev=0 --match 'v*.*.*' HEAD^ 2>/dev/null || true)
if [ -z "$previous" ]; then
  echo "migrations-old-binary: no earlier release tag; skipping"
  count "skipped 1 old-binary check, no earlier release tag"
  exit 0
fi

scratch=$(mktemp -d)
worktree=$scratch/release
clean_up() {
  trap '' HUP INT TERM
  remove_shared_postgres
  in_own_session git worktree remove --force "$worktree" 2>/dev/null || true
  rm -rf "$scratch"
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

git worktree add --detach "$worktree" "$previous" >/dev/null
added=$(python3 scripts/check-migrations.py add-new --release "$worktree" --tag "$previous")
if [ -z "$added" ]; then
  echo "migrations-old-binary: no migration since $previous, which passed its own store tests"
  count "skipped 1 old-binary check, no migration since $previous"
  exit 0
fi

set --
for entry in $tests; do
  set -- "$@" --package "${entry%%:*}"
done
features=$(cargo metadata --manifest-path "$worktree/rust/Cargo.toml" --format-version 1 --no-deps |
  python3 scripts/rust-test-features.py "$@")
for target in $(echo "$tests" | tr ' ' '\n' | sed 's/^[^:]*://' | sort -u); do
  set -- "$@" --test "$target"
done

start_shared_postgres migrations-old-binary.sh "baukit-old-binary-$$-$(od -An -N4 -tx1 /dev/urandom | tr -d '[:space:]')"
echo "migrations-old-binary: $previous store tests with these migrations added:"
echo "$added"
env -u BAUKIT_GATE_COUNTS cargo test --manifest-path "$worktree/rust/Cargo.toml" --no-fail-fast \
  "$@" --features "$features" -- --ignored
count "checked $(echo "$tests" | wc -w | tr -d ' ') old-binary test targets"
