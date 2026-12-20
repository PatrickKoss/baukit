#!/bin/sh
# Runs the Playwright CLI of web/node_modules in one pinned image, so fonts, rendering and the
# browsers' system libraries are the same on every machine. The container has no network.
set -eu

image=mcr.microsoft.com/playwright:v1.66.0-noble@sha256:34fd38488e4367bb217f88795119f8f07eb2822ee8684d7f24d3430945319bbe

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

# The container runs under the Docker daemon's cgroup, outside the step's memory limit, so it gets
# that limit itself: the gate's BAUKIT_GATE_MEMORY_BYTES, else this process's cgroup memory.max.
memory_limit() {
  if [ -n "${BAUKIT_GATE_MEMORY_BYTES:-}" ]; then
    echo "$BAUKIT_GATE_MEMORY_BYTES"
    return
  fi
  cgroup=$(sed -n 's/^0:://p' /proc/self/cgroup 2>/dev/null || true)
  limit=$(cat "${BAUKIT_CGROUP_ROOT:-/sys/fs/cgroup}$cgroup/memory.max" 2>/dev/null || true)
  case "$limit" in
    '' | *[!0-9]*) ;;
    *) echo "$limit" ;;
  esac
}

arguments=$#
user="$(id -u):$(id -g)"
# Rootless Docker maps root in the container to the user who runs it; another user there could not
# write the checkout.
case "$(docker info --format '{% raw %}{{json .SecurityOptions}}{% endraw %}')" in
  *rootless*) user=0:0 ;;
esac
cpus="${BAUKIT_PLAYWRIGHT_CPUS:-${E2E_WORKERS:-2}}"
set -- "$@" --rm --init --shm-size=512m --pids-limit=512 --cpus="$cpus" --network none --platform linux/amd64 \
  --user "$user" --env HOME=/tmp --volume "$root:$root" --workdir "$web"
if [ -n "${BAUKIT_DOCKER_CGROUP_PARENT:-}" ]; then
  set -- "$@" --cgroup-parent "$BAUKIT_DOCKER_CGROUP_PARENT"
fi
memory=$(memory_limit)
if [ -n "$memory" ]; then
  set -- "$@" --memory "$memory" --memory-swap "$memory"
fi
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
