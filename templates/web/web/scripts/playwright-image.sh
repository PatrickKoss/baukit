#!/bin/sh
# Runs the Playwright CLI of web/node_modules in one pinned image, so fonts, rendering and the
# browsers' system libraries are the same on every machine. The container has no network.
set -eu

image=mcr.microsoft.com/playwright:v1.63.0-noble@sha256:eff16c30e6f3f4af0a03fa4b706120d5e9b0891c344a27d64559aff5900a4a27

web=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
root=$(dirname -- "$web")

installed=$(sed -n 's/^  "version": "\(.*\)",$/\1/p' "$web/node_modules/@playwright/test/package.json")
case "$image" in
  *":v$installed-"*) ;;
  *)
    echo "playwright-image: @playwright/test is $installed, but the image is $image; change both together" >&2
    exit 1
    ;;
esac

arguments=$#
user="$(id -u):$(id -g)"
# Rootless Docker maps root in the container to the user who runs it; another user there could not
# write the checkout.
case "$(docker info --format '{% raw %}{{json .SecurityOptions}}{% endraw %}')" in
  *rootless*) user=0:0 ;;
esac
set -- "$@" --rm --init --ipc=host --network none --platform linux/amd64 \
  --user "$user" --env HOME=/tmp --volume "$root:$root" --workdir "$web"
for name in CI E2E_WORKERS E2E_WEB_PORT E2E_WEBKIT_SKIP E2E_ALL_PURPOSES PLAYWRIGHT_JSON_OUTPUT_FILE; do
  set -- "$@" --env "$name"
done
report=${PLAYWRIGHT_JSON_OUTPUT_FILE:-}
if [ -n "$report" ]; then
  mkdir -p "$(dirname -- "$report")"
  report_directory=$(CDPATH='' cd -- "$(dirname -- "$report")" && pwd)
  set -- "$@" --volume "$report_directory:$report_directory"
fi
set -- "$@" "$image" node node_modules/@playwright/test/cli.js
while [ "$arguments" -gt 0 ]; do
  set -- "$@" "$1"
  shift
  arguments=$((arguments - 1))
done
exec docker run "$@"
