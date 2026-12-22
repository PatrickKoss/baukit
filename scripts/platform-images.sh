#!/usr/bin/env bash
set -euo pipefail

repo_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)

usage() {
  printf 'usage: %s [--rendered DIR]\n' "$0" >&2
  exit 2
}

rendered_dir=${BAUKIT_PLATFORM_RENDERED_DIR:-}
while (($# > 0)); do
  case "$1" in
    --rendered)
      (($# >= 2)) || usage
      rendered_dir=$2
      shift 2
      ;;
    --rendered=*)
      rendered_dir=${1#--rendered=}
      shift
      ;;
    *)
      usage
      ;;
  esac
done

# shellcheck source=deploy/lib/tools.sh
. "$repo_root/deploy/lib/tools.sh"
if [[ -n $rendered_dir ]]; then
  if [[ ! -d $rendered_dir ]] || [[ -z $(find "$rendered_dir" -maxdepth 1 -type f -name '*.yaml' -print -quit) ]]; then
    printf 'ERROR: rendered platform directory is missing or empty: %s\n' "$rendered_dir" >&2
    exit 2
  fi
  baukit_use_tools "$repo_root" trivy
else
  baukit_use_tools "$repo_root" kustomize kubeconform helm flux kyverno trivy
fi

cache_dir=${BAUKIT_TRIVY_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/baukit/trivy}
work_dir=$(mktemp -d)
clean_up() {
  trap '' HUP INT TERM
  rm -rf -- "$work_dir"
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

if [[ -z $rendered_dir ]]; then
  rendered_dir="$work_dir/rendered"
  "$repo_root/deploy/platform/validate.sh" --render-to "$rendered_dir" >/dev/null
fi
mkdir -p "$cache_dir"
# shellcheck source=deploy/platform/registry-mirrors.sh
source "$repo_root/deploy/platform/registry-mirrors.sh"
# Scans read through the local pull-through caches when they run, see registry-mirrors.sh.
registry_mirrors_trivy_config >"$work_dir/trivy.yaml"
PYTHONDONTWRITEBYTECODE=1 python3 "$repo_root/deploy/platform/lint/platform_images.py" \
  --rendered "$rendered_dir" --repo-root "$repo_root" --cache "$cache_dir" \
  --work "$work_dir" --trivy-config "$work_dir/trivy.yaml" --allowlist "$repo_root/deploy/platform/lint/image-findings.toml"
