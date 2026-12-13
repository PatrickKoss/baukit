#!/usr/bin/env bash
# Asks the registry for every image digest a deploy/gitops overlay pins, and fails when one is
# missing or a product image was built with another Baukit version than the chart of the overlay.
# Usage: scripts/check-release.sh [--overlay NAME] [--between-releases]
# BAUKIT_ROOT names a Baukit checkout. Without it the script keeps one per version in the user cache.
set -euo pipefail

repo_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
version=v{{ context.template_version }}
cache=${XDG_CACHE_HOME:-$HOME/.cache}/baukit

if [[ -z ${BAUKIT_ROOT:-} ]]; then
  BAUKIT_ROOT=$cache/checkouts/$version
  if [[ ! -d $BAUKIT_ROOT ]]; then
    mkdir -p "$cache/checkouts"
    staging=$(mktemp -d "$BAUKIT_ROOT.tmp.XXXXXX")
    trap 'rm -rf "$staging"' EXIT
    git clone --quiet --branch "$version" --depth 1 https://github.com/PatrickKoss/baukit.git "$staging/checkout"
    python3 -c 'import os, sys; os.rename(sys.argv[1], sys.argv[2])' "$staging/checkout" "$BAUKIT_ROOT" 2>/dev/null ||
      [[ -d $BAUKIT_ROOT ]]
  fi
fi

BAUKIT_TOOLS_DIR=${BAUKIT_TOOLS_DIR:-$cache/tools}
export BAUKIT_TOOLS_DIR
"$BAUKIT_ROOT/scripts/install-deploy-tools.sh" --only helm,kustomize >&2
PATH="$BAUKIT_TOOLS_DIR/bin:$PATH" cargo run --quiet --locked \
  --manifest-path "$BAUKIT_ROOT/cli/Cargo.toml" --bin baukit -- \
  release check --root "$repo_root" --baukit-root "$BAUKIT_ROOT" "$@"
