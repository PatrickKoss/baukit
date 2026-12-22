#!/bin/sh
# Runs the previous release's store tests against a database that HEAD's migrations built, so a
# migration that breaks the binaries still running during a rollout fails CI (F-58, G-06).
#
# The tests to run are `[old_binary] tests` in rust/migrations.toml, as `crate:test-target` pairs.
# They take the database from BAUKIT_TEST_DATABASE_URL, so only releases whose baukit-test honours it can be
# listed. With no tests listed the step reports that and passes.
set -eu

repository_root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$repository_root"
# shellcheck source=scripts/own-session.sh
. scripts/own-session.sh

tests=$(python3 -c '
import tomllib
data = tomllib.load(open("rust/migrations.toml", "rb"))
print(" ".join(data.get("old_binary", {}).get("tests", [])))
')
if [ -z "$tests" ]; then
  echo "migrations-old-binary: no old-binary tests listed in rust/migrations.toml; skipping"
  [ -z "${BAUKIT_GATE_COUNTS:-}" ] || echo "skipped 1 old-binary check, rust/migrations.toml lists no tests" >>"$BAUKIT_GATE_COUNTS"
  exit 0
fi

previous=$(git describe --tags --abbrev=0 --match 'v*.*.*' HEAD^ 2>/dev/null || true)
if [ -z "$previous" ]; then
  echo "migrations-old-binary: no earlier release tag; skipping"
  [ -z "${BAUKIT_GATE_COUNTS:-}" ] || echo "skipped 1 old-binary check, no earlier release tag" >>"$BAUKIT_GATE_COUNTS"
  exit 0
fi

scratch=$(mktemp -d)
worktree=$scratch/release
fifo=$scratch/stdin
mkfifo "$fifo"
# dash drops a signal that reaches a new child before it reset its traps, so a stop writes this file
# first and the child looks for it, see
# https://git.kernel.org/pub/scm/utils/dash/dash.git/tree/src/trap.c?h=v0.5.12#n94
stop_file=$scratch/stop
clean_up() {
  trap '' HUP INT TERM
  echo stopping >"$stop_file" || true
  if [ -n "${!:-}" ]; then
    kill "$!" 2>/dev/null || true
    wait "$!" 2>/dev/null || true
  fi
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
exec 3<>"$fifo"
(
  [ ! -e "$stop_file" ] || exit 143
  exec python3 scripts/check-migrations.py serve
) <"$fifo" >"$scratch/url" 3>&- &
while [ ! -s "$scratch/url" ]; do
  kill -0 "$!" 2>/dev/null || { echo "migrations-old-binary: migrating HEAD failed" >&2; exit 1; }
  sleep 1
done
BAUKIT_TEST_DATABASE_URL=$(head -n 1 "$scratch/url")
export BAUKIT_TEST_DATABASE_URL

echo "migrations-old-binary: $previous store tests against HEAD's schema"
for entry in $tests; do
  crate=${entry%%:*}
  target=${entry#*:}
  cargo test --manifest-path "$worktree/rust/Cargo.toml" -p "$crate" --test "$target" -- --include-ignored
  [ -z "${BAUKIT_GATE_COUNTS:-}" ] || echo "checked 1 old-binary test targets" >>"$BAUKIT_GATE_COUNTS"
done
