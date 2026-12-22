#!/usr/bin/env bash
# Asks the registry for every image digest a deploy/gitops overlay pins, and fails when one is
# missing or a product image was built with another Baukit version than the chart of the overlay.
# Usage: scripts/check-release.sh [--overlay NAME] [--between-releases]
# BAUKIT_ROOT names a Baukit checkout you reviewed. Without it the script keeps one per version in the
# user cache, and runs it only when its commit is the one that published the crates in backend/Cargo.lock.
# BAUKIT_REGISTRY_ADDRESS=HOST=ADDRESS looks up the images of HOST at another address, such as a tunnel.
set -euo pipefail

repo_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
version=v{{ context.template_version }}
cache=${XDG_CACHE_HOME:-$HOME/.cache}/baukit

require_commit() {
  local actual
  actual=$(git -C "$1" rev-parse HEAD)
  if [[ $actual != "$2" ]]; then
    echo "check-release: $3 is the commit $actual, but the Baukit crates in backend/Cargo.lock were published from $2. Somebody may have moved the tag. Nothing of it ran." >&2
    return 1
  fi
}

if [[ -z ${BAUKIT_ROOT:-} ]]; then
  published=$(python3 "$repo_root/scripts/baukit-commit.py" "${version#v}")
  BAUKIT_ROOT=$cache/checkouts/$version
  if [[ ! -d $BAUKIT_ROOT ]]; then
    mkdir -p "$cache/checkouts"
    staging=$(mktemp -d "$BAUKIT_ROOT.tmp.XXXXXX")
    clean_up() {
      trap '' HUP INT TERM
      rm -rf "$staging"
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
    git clone --quiet --branch "$version" --depth 1 https://github.com/PatrickKoss/baukit.git "$staging/checkout"
    require_commit "$staging/checkout" "$published" "the Baukit tag $version"
    python3 -c 'import os, sys; os.rename(sys.argv[1], sys.argv[2])' "$staging/checkout" "$BAUKIT_ROOT" 2>/dev/null ||
      [[ -d $BAUKIT_ROOT ]]
  fi
  require_commit "$BAUKIT_ROOT" "$published" "the checkout $BAUKIT_ROOT"
fi

BAUKIT_TOOLS_DIR=${BAUKIT_TOOLS_DIR:-$cache/tools}
export BAUKIT_TOOLS_DIR
"$BAUKIT_ROOT/scripts/install-deploy-tools.sh" --only helm,kustomize >&2
PATH="$BAUKIT_TOOLS_DIR/bin:$PATH" cargo run --quiet --locked \
  --manifest-path "$BAUKIT_ROOT/cli/Cargo.toml" --bin baukit -- \
  release check --root "$repo_root" --baukit-root "$BAUKIT_ROOT" \
  ${BAUKIT_REGISTRY_ADDRESS:+--registry-address "$BAUKIT_REGISTRY_ADDRESS"} "$@"
