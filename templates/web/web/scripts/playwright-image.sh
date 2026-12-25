#!/bin/sh
# Runs the Playwright CLI of web/node_modules in one pinned image, so fonts, rendering and the
# browsers' system libraries are the same on every machine. The container has no network.
set -eu

image=mcr.microsoft.com/playwright:v1.66.1-noble@sha256:6e51ecafc37cbc4a35e851b5610767561f89e7f0de7d2e91032b74a24f854199

# A WebKit worker took up to 203 processes and threads on 16 CPUs and more on more CPUs. The limit
# only stops a runaway, so each worker gets more than twice that.
pids_base=256
pids_per_worker=512
cpus_per_worker=2
# For a run whose worker count this script cannot tell.
assumed_workers=8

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

# Prints the worker count of the run, or nothing when it is a percentage or left to the Playwright
# config. --workers and -j win over E2E_WORKERS, as in Playwright.
worker_count() {
  count=${E2E_WORKERS:-}
  while [ $# -gt 0 ]; do
    case "$1" in
      --workers=*) count=${1#--workers=} ;;
      --workers | -j) count=${2:-} ;;
      -j*) count=${1#-j} ;;
    esac
    shift
  done
  case "$count" in
    '' | 0* | *[!0-9]*) ;;
    *) echo "$count" ;;
  esac
}

arguments=$#
workers=$(worker_count "$@")
workers=${workers:-$assumed_workers}
pids_limit=$((pids_base + pids_per_worker * workers))
user="$(id -u):$(id -g)"
daemon=$(docker info --format '{% raw %}{{.NCPU}} {{json .SecurityOptions}}{% endraw %}')
# Rootless Docker maps root in the container to the user who runs it; another user there could not
# write the checkout.
case "$daemon" in
  *rootless*) user=0:0 ;;
esac
cpus=$((cpus_per_worker * workers))
daemon_cpus=${daemon%% *}
# Docker refuses to start a container with more CPUs than its host has.
if [ "$cpus" -gt "$daemon_cpus" ]; then
  cpus=$daemon_cpus
fi
cpus=${BAUKIT_PLAYWRIGHT_CPUS:-$cpus}
set -- "$@" --rm --init --shm-size=512m --pids-limit="$pids_limit" --cpus="$cpus" --network none --platform linux/amd64 \
  --user "$user" --env HOME=/tmp --env TINI_KILL_PROCESS_GROUP=1 --volume "$root:$root" --workdir "$web"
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
# Runs in the container, because its pids.events is gone once it ends. The watcher reports while
# Playwright still runs, since a run at the limit can hang, and it starts no process of its own
# after the browsers. The line comes again at the end, below Playwright's list of timeouts. TINI_KILL_PROCESS_GROUP sends a signal to Playwright too, and the trap keeps
# the shell alive for Playwright's status.
run_playwright=$(
  cat <<'CONTAINER'
trap : INT TERM
events=${BAUKIT_CGROUP_ROOT:-/sys/fs/cgroup}/pids.events
report_refusals() {
  while read -r event times; do
    if [ "$event" = max ] && [ "$times" -gt 0 ]; then
      trap '' INT TERM
      echo "playwright-image: the container reached its limit of $limit processes and threads, so browsers can fail or hang; run fewer workers with E2E_WORKERS or --workers" >&2
      return 0
    fi
  done <"$events"
  return 1
}
watch_refusals() {
  exec {silence}<> <(:)
  until report_refusals; do
    read -rt 2 -u "$silence"
  done
  return 0
}
limit=$0
if [ -r "$events" ]; then
  watch_refusals &
  watcher=$!
fi
node node_modules/@playwright/test/cli.js "$@"
status=$?
if [ -n "${watcher:-}" ]; then
  kill "$watcher" 2>/dev/null
  wait "$watcher" 2>/dev/null
  report_refusals
fi
exit "$status"
CONTAINER
)
set -- "$@" "$image" bash -c "$run_playwright" "$pids_limit"
while [ "$arguments" -gt 0 ]; do
  set -- "$@" "$1"
  shift
  arguments=$((arguments - 1))
done
docker image inspect "$image" >/dev/null 2>&1 ||
  bash "$root/scripts/docker-retry.sh" docker pull --quiet --platform linux/amd64 "$image" >/dev/null
exec docker run "$@"
