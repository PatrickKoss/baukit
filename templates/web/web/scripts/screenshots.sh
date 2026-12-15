#!/bin/sh
# Compares the screens in e2e/qa.config.ts with e2e/screenshots/baselines, or records them anew
# with --update. It runs Playwright through scripts/playwright-image.sh, so fonts and rendering
# are the same on every machine. It reads web/dist, so build the app first.
set -eu

web=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)

case "${1:-}" in
  "") mode=none ;;
  --update) mode=all ;;
  *) echo "usage: scripts/screenshots.sh [--update]" >&2; exit 2 ;;
esac

if [ ! -f "$web/dist/index.html" ]; then
  echo "screenshots: $web/dist is missing; run 'pnpm run build:e2e' first" >&2
  exit 1
fi

if [ "$mode" = all ]; then
  rm -f "$web"/e2e/screenshots/baselines/*.png
fi

# The specs serve dist/ and the API stubs through page.route.
exec sh "$web/scripts/playwright-image.sh" test \
  --config e2e/playwright.screenshots.config.ts --update-snapshots="$mode"
