#!/bin/sh
set -eu

repository_root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
install_root=${RUNNER_TEMP:?}/corepack

mkdir -p "$install_root"
cp "$repository_root/.github/corepack/package.json" "$repository_root/.github/corepack/package-lock.json" "$install_root/"
npm ci --prefix "$install_root"
echo "$install_root/node_modules/.bin" >>"${GITHUB_PATH:?}"
