#!/usr/bin/env bash
set -euo pipefail

# Turbo builds each package after its workspace dependencies. Its cache lets ts-check's later
# `turbo run build` skip these packages without rewriting dist/, which fixture lanes install from.
repo_root=$(cd "$(dirname "$0")/.." && pwd)
filters=()
while read -r package; do
    [[ -z "$package" || "$package" == \#* ]] && continue
    filters+=(--filter "$package")
done <"$repo_root/scripts/fixture-ts-packages.txt"
cd "$repo_root/typescript"
corepack pnpm exec turbo run build --concurrency=4 "${filters[@]}"
