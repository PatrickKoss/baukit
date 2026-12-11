#!/bin/sh
# Sourced by rust-tests.sh and cli-tests.sh. insta_begin makes a missing or changed snapshot
# fail the run instead of writing a new file, and asks insta to list every snapshot a test
# read. insta_reject_unreferenced then fails on a .snap file no test read, without running the
# suite a second time as `cargo insta test --unreferenced=reject` would.

insta_references_file=

insta_begin() {
  INSTA_UPDATE=no
  export INSTA_UPDATE
  insta_references_file=$(mktemp)
  INSTA_SNAPSHOT_REFERENCES_FILE=$insta_references_file
  export INSTA_SNAPSHOT_REFERENCES_FILE
}

insta_end() {
  [ -z "$insta_references_file" ] || rm -f "$insta_references_file"
}

# $1 names the caller in errors, $2 is the directory to search. Prints each .snap file under $2
# (target directories skipped) that no test referenced, and returns 1 when there is one.
insta_reject_unreferenced() {
  referenced=$(mktemp)
  while IFS= read -r path; do
    realpath -m -- "$path"
  done <"$insta_references_file" | sort -u >"$referenced"
  unreferenced=$(find "$2" -name target -prune -o -type f -name '*.snap' -print |
    while IFS= read -r path; do realpath -- "$path"; done | sort -u | comm -23 - "$referenced")
  rm -f "$referenced"
  [ -n "$unreferenced" ] || return 0
  echo "$1: no test references these insta snapshots; delete them or restore their test:" >&2
  printf '%s\n' "$unreferenced" | sed 's/^/  /' >&2
  return 1
}
