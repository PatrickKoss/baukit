#!/bin/sh
# Compares the screens in e2e/qa.config.ts with e2e/screenshots/baselines, or records them anew
# with --update. It runs Playwright in one pinned image, so fonts and rendering are the same on
# every machine. It reads web/dist, so build the app first.
set -eu

image=mcr.microsoft.com/playwright:v1.63.0-noble@sha256:eff16c30e6f3f4af0a03fa4b706120d5e9b0891c344a27d64559aff5900a4a27

web=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
root=$(dirname -- "$web")

case "${1:-}" in
  "") mode=none ;;
  --update) mode=all ;;
  *) echo "usage: scripts/screenshots.sh [--update]" >&2; exit 2 ;;
esac

if [ ! -f "$web/dist/index.html" ]; then
  echo "screenshots: $web/dist is missing; run 'pnpm run build:e2e' first" >&2
  exit 1
fi

installed=$(sed -n 's/^  "version": "\(.*\)",$/\1/p' "$web/node_modules/@playwright/test/package.json")
case "$image" in
  *":v$installed-"*) ;;
  *)
    echo "screenshots: @playwright/test is $installed, but the image is $image; change both together" >&2
    exit 1
    ;;
esac

if [ "$mode" = all ]; then
  rm -f "$web"/e2e/screenshots/baselines/*.png
fi

# The container has no network: the specs serve dist/ and the API stubs through page.route.
exec docker run --rm --init --ipc=host --network none --platform linux/amd64 \
  --user "$(id -u):$(id -g)" --env HOME=/tmp --env CI="${CI:-}" \
  --volume "$root:$root" --workdir "$web" "$image" \
  node node_modules/@playwright/test/cli.js test \
  --config e2e/playwright.screenshots.config.ts --update-snapshots="$mode"
