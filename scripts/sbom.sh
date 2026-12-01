#!/usr/bin/env bash
# Writes CycloneDX SBOMs for the Cargo and pnpm workspaces and an OpenVEX document for the accepted
# advisories into .ci-gate/sbom/ (or --out DIR). trivy comes from .tools/bin (see deploy/tools.toml)
# or PATH. Usage: scripts/sbom.sh [--out DIR] [--version X.Y.Z]
set -euo pipefail

repo_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
out_dir="$repo_root/.ci-gate/sbom"
version=""

usage() {
  printf 'usage: %s [--out DIR] [--version X.Y.Z]\n' "$0" >&2
  exit 2
}

while [[ $# -gt 0 ]]; do
  case $1 in
    --out) [[ $# -ge 2 ]] || usage; out_dir=$2; shift 2 ;;
    --version) [[ $# -ge 2 ]] || usage; version=$2; shift 2 ;;
    *) usage ;;
  esac
done

trivy=${TRIVY:-"$repo_root/.tools/bin/trivy"}
[[ -x $trivy ]] || trivy=$(command -v trivy) || {
  printf 'trivy not found; run scripts/install-deploy-tools.sh --only trivy\n' >&2
  exit 2
}
if [[ -z $version ]]; then
  version=$(git -C "$repo_root" describe --tags --always)
fi
mkdir -p "$out_dir"
out_dir=$(cd -- "$out_dir" && pwd)

workspaces=(rust cli typescript)
for workspace in "${workspaces[@]}"; do
  sbom="$out_dir/baukit-$workspace.cdx.json"
  "$trivy" fs --quiet --format cyclonedx --output "$sbom" "$repo_root/$workspace"
  # trivy refuses an SBOM it cannot decode, so this checks every file it just wrote.
  "$trivy" sbom --quiet --scanners license --format json --output /dev/null "$sbom"
  printf 'wrote %s\n' "$sbom"
done

(cd "$repo_root" && python3 scripts/generate-vex.py \
  --osv osv-scanner.toml \
  --deny rust/deny.toml \
  --deny cli/deny.toml \
  --product "pkg:github/PatrickKoss/baukit@${version#v}" \
  --output "$out_dir/baukit.openvex.json")
printf 'wrote %s\n' "$out_dir/baukit.openvex.json"
