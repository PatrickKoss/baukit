#!/bin/sh
# Diffs the tracked template OpenAPI documents and the platform API cut in fixtures/platform-api
# against the last release tag with oasdiff and writes the breaking changes to a markdown report for the release changeset's upgrade notes.
# While the workspace version is 0.x the script reports and passes; from 1.0 on a breaking
# change fails it.
set -eu

usage() {
  echo "usage: scripts/openapi-breaking.sh [--base TAG] [--report FILE]" >&2
  exit 2
}

script_root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
repo_root=$(git rev-parse --show-toplevel)
cd "$repo_root"

specs="templates/backend/backend/openapi.json templates/backend/__auth__/backend/openapi.json fixtures/platform-api/v1/openapi.json"
app_name_placeholder='{{ context.app_name }}'
fixture_app_name=openapi-breaking-fixture
report=.ci-gate/openapi-breaking.md
base=

while [ $# -gt 0 ]; do
  case "$1" in
    --base) [ $# -ge 2 ] || usage; base=$2; shift 2 ;;
    --report) [ $# -ge 2 ] || usage; report=$2; shift 2 ;;
    *) usage ;;
  esac
done

if [ -z "$base" ]; then
  base=$(git tag --list 'v[0-9]*' --merged HEAD --no-contains HEAD --sort=-v:refname | head -n 1)
fi
if [ -z "$base" ]; then
  echo "ERROR: no release tag v* below HEAD; fetch the tags (fetch-depth: 0) or pass --base" >&2
  exit 2
fi

if [ -z "${OASDIFF:-}" ]; then
  # shellcheck source=deploy/lib/tools.sh
  . "$script_root/deploy/lib/tools.sh"
  baukit_use_tools "$script_root" oasdiff
  OASDIFF=oasdiff
fi

version=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\([^"]*\)"/\1/p' rust/Cargo.toml)
major=${version%%.*}
case "$major" in
  '' | *[!0-9]*) echo "ERROR: no workspace version in rust/Cargo.toml" >&2; exit 2 ;;
esac

work=$(mktemp -d)
clean_up() {
  trap '' HUP INT TERM
  rm -rf "$work"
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

render() {
  sed "s/$app_name_placeholder/$fixture_app_name/g" "$1" >"$2"
}

breaking=0
compared=0
added=0
{
  printf '# Breaking OpenAPI changes since %s\n\n' "$base"
  printf 'Workspace version %s. ' "$version"
  if [ "$major" -ge 1 ]; then
    printf 'A breaking change fails the gate.\n'
  else
    printf 'Breaking changes are allowed during 0.x and go into the upgrade notes.\n'
  fi
} >"$work/report.md"

for spec in $specs; do
  printf '\n## %s\n\n' "$spec" >>"$work/report.md"
  if ! git cat-file -e "$base:$spec" 2>/dev/null; then
    printf 'New since %s.\n' "$base" >>"$work/report.md"
    added=$((added + 1))
    continue
  fi
  compared=$((compared + 1))
  git show "$base:$spec" >"$work/base.raw"
  render "$work/base.raw" "$work/base.json"
  render "$spec" "$work/revision.json"
  status=0
  "$OASDIFF" breaking "$work/base.json" "$work/revision.json" \
    --format singleline --fail-on WARN --color never >"$work/diff.txt" || status=$?
  case "$status" in
    0) printf 'No breaking changes.\n' >>"$work/report.md" ;;
    1)
      breaking=1
      sed 's/^/- /' "$work/diff.txt" >>"$work/report.md"
      ;;
    *)
      cat "$work/diff.txt" >&2
      echo "ERROR: oasdiff failed on $spec with exit code $status" >&2
      exit "$status"
      ;;
  esac
done

mkdir -p "$(dirname -- "$report")"
cp "$work/report.md" "$report"
cat "$report"
if [ -n "${BAUKIT_GATE_COUNTS:-}" ]; then
  echo "checked $compared OpenAPI documents" >>"$BAUKIT_GATE_COUNTS"
  [ "$added" -eq 0 ] || echo "skipped $added new since $base" >>"$BAUKIT_GATE_COUNTS"
fi

if [ "$breaking" -eq 1 ] && [ "$major" -ge 1 ]; then
  echo "ERROR: breaking OpenAPI changes since $base at version $version (see $report)" >&2
  exit 1
fi
