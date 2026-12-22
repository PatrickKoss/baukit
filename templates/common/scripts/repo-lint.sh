#!/bin/sh
set -eu

repository_root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd -P)
cd "$repository_root"

usage() {
  echo "usage: sh scripts/repo-lint.sh workflow-lint|secret-scan|osv|deny|python-lint|shell-lint" >&2
  exit 2
}

in_git_repository() {
  [ "$(git rev-parse --show-toplevel 2>/dev/null)" = "$repository_root" ]
}

# Prints NUL-separated repository files matching the patterns, tracked or not, without ignored and deleted files.
repository_files() {
  if in_git_repository; then
    git ls-files -z --cached --others --exclude-standard -- "$@" \
      | python3 -c '
import os, sys
for name in sys.stdin.buffer.read().split(b"\0"):
    if os.path.isfile(name):
        sys.stdout.buffer.write(name + b"\0")
'
    return
  fi
  for pattern in "$@"; do
    find . -name node_modules -prune -o -name target -prune -o -name .git -prune \
      -o -type f -name "$pattern" -print0
  done
}

# Tells the gate what the step checked. Outside a gate step it does nothing.
note() {
  [ -z "${BAUKIT_GATE_COUNTS:-}" ] || printf '%s\n' "$*" >>"$BAUKIT_GATE_COUNTS"
}

count_files() {
  repository_files "$@" | tr '\0' '\n' | grep -c . || true
}

has_files() {
  [ -n "$(repository_files "$@" | tr -d '\0')" ]
}

# Prints files matching the patterns, one per line, without test fixtures, vendored code and node_modules.
lockfiles() {
  repository_files "$@" | tr '\0' '\n' | sed 's#^\./##' \
    | grep -Ev '(^|/)(fixtures|vendor|node_modules)/' | sort
}

cargo_lockfiles() {
  lockfiles '*Cargo.lock' | grep -E '(^|/)Cargo\.lock$' || true
}

js_lockfiles() {
  lockfiles '*pnpm-lock.yaml' '*package-lock.json' \
    | grep -E '(^|/)(pnpm-lock\.yaml|package-lock\.json)$' || true
}

# Prints backend/ when it has a Cargo.toml, then each other directory with a Cargo.toml next to a Cargo.lock.
cargo_workspaces() {
  if [ -f backend/Cargo.toml ]; then
    echo backend
  fi
  cargo_lockfiles | while IFS= read -r lockfile; do
    workspace=$(dirname -- "$lockfile")
    if [ "$workspace" != backend ] && [ -f "$workspace/Cargo.toml" ]; then
      echo "$workspace"
    fi
  done
}

workflow_lint() {
  actionlint .github/workflows/*.yml
  zizmor --offline --persona regular --config zizmor.yml .github/workflows
  set -- .github/workflows/*.yml
  note "checked $# workflows"
}

secret_scan() {
  if in_git_repository && git rev-parse --verify HEAD >/dev/null 2>&1; then
    gitleaks git --no-banner --redact --log-opts=HEAD .
    note "checked $(git rev-list --count HEAD) commits"
  else
    gitleaks dir --no-banner --redact .
    note "checked $(count_files '*') files"
  fi
}

osv() {
  resolved=$(mktemp -d)
  clean_up() {
    trap '' HUP INT TERM
    rm -rf "$resolved"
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
  set --
  while IFS= read -r lockfile; do
    [ -f "$lockfile" ] || continue
    workspace=$(dirname -- "$lockfile")
    if [ ! -f "$workspace/Cargo.toml" ]; then
      set -- "$@" -L "$lockfile"
      continue
    fi
    python3 scripts/osv-resolved-lock.py "$workspace/Cargo.toml" "$resolved/$workspace"
    set -- "$@" -L "$resolved/$workspace/Cargo.lock"
  done <<EOF
$(cargo_lockfiles)
EOF
  while IFS= read -r lockfile; do
    if [ -f "$lockfile" ]; then
      set -- "$@" -L "$lockfile"
    fi
  done <<EOF
$(js_lockfiles)
EOF
  if [ "$#" -eq 0 ]; then
    echo "repo lint: no lockfile to scan"
    note "checked 0 lockfiles"
    return
  fi
  osv-scanner scan source --config osv-scanner.toml "$@"
  note "checked $(($# / 2)) lockfiles"
}

deny() {
  workspaces=$(cargo_workspaces)
  if [ -z "$workspaces" ]; then
    echo "repo lint: no Rust workspace to check"
    note "checked 0 Rust workspaces"
    return
  fi
  failed=""
  while IFS= read -r workspace; do
    config=backend/deny.toml
    if [ -f "$workspace/deny.toml" ]; then
      config=$workspace/deny.toml
    fi
    echo "repo lint: cargo deny $workspace with $config"
    cargo deny --manifest-path "$workspace/Cargo.toml" --config "$config" check || failed="$failed $workspace"
  done <<EOF
$workspaces
EOF
  if [ -n "$failed" ]; then
    echo "repo lint: cargo deny failed for:$failed" >&2
    return 1
  fi
  note "checked $(printf '%s\n' "$workspaces" | grep -c .) Rust workspaces"
}

python_lint() {
  if ! has_files '*.py'; then
    echo "repo lint: no Python files"
    note "checked 0 Python files"
    return
  fi
  repository_files '*.py' | xargs -0 ruff check --force-exclude
  repository_files '*.py' | xargs -0 ruff format --check --force-exclude
  note "checked $(count_files '*.py') Python files"
}

shell_lint_exclusions() {
  python3 - <<'PY'
import tomllib

with open("baukit.toml", "rb") as source:
    quality = tomllib.load(source).get("quality", {})
for glob in quality.get("shell_lint_exclude", []):
    print(f":(exclude,glob){glob}")
PY
}

shell_lint() {
  exclusions=$(shell_lint_exclusions)
  set -- '*.sh'
  while IFS= read -r exclusion; do
    if [ -n "$exclusion" ]; then
      set -- "$@" "$exclusion"
    fi
  done <<EOF
$exclusions
EOF
  if ! has_files "$@"; then
    echo "repo lint: no shell scripts"
    note "checked 0 shell scripts"
    return
  fi
  repository_files "$@" | xargs -0 shellcheck
  note "checked $(count_files "$@") shell scripts"
}

[ "$#" -eq 1 ] || usage
case "$1" in
  workflow-lint) workflow_lint ;;
  secret-scan) secret_scan ;;
  osv) osv ;;
  deny) deny ;;
  python-lint) python_lint ;;
  shell-lint) shell_lint ;;
  *) usage ;;
esac
