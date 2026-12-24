{% if context.pwa and not context.web %}#!/bin/sh
# Usage: build-tracked-worker.sh COMMAND...
# Runs the command that builds the service worker, and fails when it changed a tracked file of the
# mobile app. A worker that was rebuilt but not committed yet passes.
set -eu

root=$(git rev-parse --show-toplevel)
index=$(git rev-parse --path-format=absolute --git-path index)
work=$(mktemp -d)
finish() {
  trap '' HUP INT TERM
  rm -rf "$work"
  trap - EXIT
  exit "$1"
}
trap 'finish "$?"' EXIT
trap 'finish 129' HUP
trap 'finish 130' INT
trap 'finish 143' TERM

tracked_tree() {
  if [ -e "$index" ]; then
    cp -p "$index" "$work/index"
  fi
  GIT_INDEX_FILE="$work/index" git -C "$root" add --update -- mobile
  GIT_INDEX_FILE="$work/index" git -C "$root" write-tree
}

before=$(tracked_tree)
"$@"
after=$(tracked_tree)
changed=$(git -C "$root" diff-tree -r --name-only "$before" "$after")
if [ -n "$changed" ]; then
  {
    echo "build:sw changed files that git tracks, so the copy in the repository is stale:"
    echo "$changed"
    echo "Run \`corepack pnpm --dir mobile run build:sw\` and commit them."
  } >&2
  exit 1
fi
{%- endif %}
