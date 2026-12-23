#!/usr/bin/env bash
set -euo pipefail

# Runs the TypeScript browser test suites in parallel inside isolated loopback namespaces.
repo_root=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo_root"

log_dir=${BAUKIT_GATE_LOG_DIR:-$repo_root/.ci-gate}
suites=()
while [[ $# -gt 0 ]]; do
    case "$1" in
        --log-dir)
            [[ $# -ge 2 ]] || { echo "ts-browser.sh: --log-dir requires a path" >&2; exit 2; }
            log_dir=$2
            shift 2
            ;;
        --log-dir=*)
            log_dir=${1#--log-dir=}
            shift
            ;;
        --)
            shift
            suites+=("$@")
            break
            ;;
        -*)
            echo "usage: scripts/ts-browser.sh [--log-dir DIR] [SUITE ...]" >&2
            exit 2
            ;;
        *)
            suites+=("$1")
            shift
            ;;
    esac
done

case "$log_dir" in
    /*) ;;
    *) log_dir=$repo_root/$log_dir ;;
esac

if [[ ${#suites[@]} -eq 0 ]]; then
    suites=(data-contracts-dexie navigation csp)
fi

PLAYWRIGHT_BROWSERS_PATH="${PLAYWRIGHT_BROWSERS_PATH:-${XDG_CACHE_HOME:-$HOME/.cache}/ms-playwright}"
export PLAYWRIGHT_BROWSERS_PATH

playwright_browsers_present() {
    node -e '
const { existsSync } = require("node:fs");
const { createRequire } = require("node:module");
const { basename, dirname, join } = require("node:path");
const pkg = join(process.argv[1], "typescript/packages/data-contracts-dexie/package.json");
const pw = createRequire(pkg)("playwright");
const chromium = pw.chromium.executablePath();
const webkit = pw.webkit.executablePath();
let dir = dirname(chromium);
while (dir !== dirname(dir) && !basename(dir).startsWith("chromium-")) {
  dir = dirname(dir);
}
const headlessDir = basename(dir).startsWith("chromium-")
  ? join(dirname(dir), basename(dir).replace(/^chromium-/, "chromium_headless_shell-"))
  : null;
const present =
  existsSync(chromium) &&
  existsSync(webkit) &&
  (headlessDir === null || existsSync(headlessDir));
process.exit(present ? 0 : 1);
' "$repo_root"
}

ensure_playwright_browsers() {
    if playwright_browsers_present; then
        return 0
    fi
    mkdir -p "$PLAYWRIGHT_BROWSERS_PATH"
    if command -v flock >/dev/null 2>&1; then
        (
            flock 9
            if ! playwright_browsers_present; then
                corepack pnpm --dir typescript --filter @baukit/data-contracts-dexie exec playwright install chromium webkit
            fi
        ) 9>"$PLAYWRIGHT_BROWSERS_PATH/.install.lock"
    else
        corepack pnpm --dir typescript --filter @baukit/data-contracts-dexie exec playwright install chromium webkit
    fi
}

ensure_playwright_browsers

max_parallel=${BAUKIT_TS_BROWSER_MAX_SUITES:-2}
if [[ ! "$max_parallel" =~ ^[1-9][0-9]*$ ]]; then
    echo "ts-browser.sh: BAUKIT_TS_BROWSER_MAX_SUITES must be a positive integer" >&2
    exit 2
fi
if [[ -n "${BAUKIT_GATE_WORKERS:-}" && "$BAUKIT_GATE_WORKERS" =~ ^[1-9][0-9]*$ ]]; then
    if (( BAUKIT_GATE_WORKERS < max_parallel )); then
        max_parallel=$BAUKIT_GATE_WORKERS
    fi
fi

report_dir=$log_dir/counts
mkdir -p "$report_dir"
work_dir=$(mktemp -d)
pids=()
suite_names=()
reports=()
active_pids=()

cleanup() {
    trap '' HUP INT TERM
    local status=$1
    mapfile -t active_pids < <(jobs -p)
    if [[ ${#active_pids[@]} -gt 0 ]]; then
        for pid in "${active_pids[@]}"; do
            kill -TERM -- "-$pid" 2>/dev/null || true
            pkill -TERM -P "$pid" 2>/dev/null || true
            kill -TERM "$pid" 2>/dev/null || true
        done
        local deadline=$((SECONDS + 5))
        while (( SECONDS < deadline )); do
            local alive=0
            for pid in "${active_pids[@]}"; do
                if kill -0 "$pid" 2>/dev/null; then
                    alive=1
                    break
                fi
            done
            (( alive == 0 )) && break
            sleep 0.1
        done
        for pid in "${active_pids[@]}"; do
            kill -KILL -- "-$pid" 2>/dev/null || true
            pkill -KILL -P "$pid" 2>/dev/null || true
            kill -KILL "$pid" 2>/dev/null || true
        done
        for pid in "${active_pids[@]}"; do
            wait "$pid" 2>/dev/null || true
        done
    fi
    rm -rf "$work_dir"
    trap - EXIT
    exit "$status"
}
trap 'cleanup "$?"' EXIT
trap 'cleanup 129' HUP
trap 'cleanup 130' INT
trap 'cleanup 143' TERM

wait_for_slot() {
    while (( ${#active_pids[@]} >= max_parallel )); do
        local remaining=()
        local freed=0
        for pid in "${active_pids[@]}"; do
            if kill -0 "$pid" 2>/dev/null; then
                remaining+=("$pid")
            else
                freed=1
            fi
        done
        active_pids=("${remaining[@]}")
        if (( freed == 0 && ${#active_pids[@]} >= max_parallel )); then
            sleep 0.05
        fi
    done
}

for suite in "${suites[@]}"; do
    wait_for_slot
    report=$report_dir/ts-browser-$suite.xml
    rm -f "$report"
    reports+=("$report")
    suite_names+=("$suite")
    suite_log=$work_dir/$suite.log
    set -m
    (
        unset BAUKIT_GATE_COUNTS
        exec scripts/with-loopback-network.sh corepack pnpm --dir typescript \
            --filter "@baukit/$suite" run test:browser \
            --reporter=default --reporter=junit --outputFile.junit="$report"
    ) >"$suite_log" 2>&1 &
    pid=$!
    set +m
    pids+=("$pid")
    active_pids+=("$pid")
done

failed=0
for index in "${!pids[@]}"; do
    pid=${pids[$index]}
    suite=${suite_names[$index]}
    suite_log=$work_dir/$suite.log
    suite_status=0
    wait "$pid" || suite_status=$?
    echo "=== ts-browser: @baukit/$suite (exit $suite_status) ==="
    cat "$suite_log"
    if [[ $suite_status -ne 0 ]]; then
        failed=$suite_status
    fi
done
active_pids=()
pids=()

if [[ $failed -ne 0 ]]; then
    exit "$failed"
fi

if [[ -n "${BAUKIT_GATE_COUNTS:-}" ]]; then
    PYTHONPATH="$repo_root/templates/common/scripts${PYTHONPATH:+:$PYTHONPATH}" \
        python3 "$repo_root/templates/common/__strict__/scripts/gate_counts.py" junit "${reports[@]}"
fi
