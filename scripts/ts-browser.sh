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

PLAYWRIGHT_BROWSERS_PATH="${PLAYWRIGHT_BROWSERS_PATH:-$repo_root/typescript/.playwright-browsers}"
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

if ! playwright_browsers_present; then
    corepack pnpm --dir typescript --filter @baukit/data-contracts-dexie exec playwright install chromium webkit
fi

report_dir=$log_dir/counts
mkdir -p "$report_dir"
work_dir=$(mktemp -d)
pids=()
suite_names=()
reports=()

cleanup() {
    local status=$?
    trap - EXIT INT TERM
    if [[ ${#pids[@]} -gt 0 ]]; then
        for pid in "${pids[@]}"; do
            pkill -TERM -P "$pid" 2>/dev/null || true
            kill -TERM "$pid" 2>/dev/null || true
        done
        for pid in "${pids[@]}"; do
            wait "$pid" 2>/dev/null || true
        done
    fi
    rm -rf "$work_dir"
    exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

for suite in "${suites[@]}"; do
    report=$report_dir/ts-browser-$suite.xml
    rm -f "$report"
    reports+=("$report")
    suite_names+=("$suite")
    suite_log=$work_dir/$suite.log
    (
        unset BAUKIT_GATE_COUNTS
        exec scripts/with-loopback-network.sh corepack pnpm --dir typescript \
            --filter "@baukit/$suite" run test:browser \
            --reporter=default --reporter=junit --outputFile.junit="$report"
    ) >"$suite_log" 2>&1 &
    pids+=("$!")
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
pids=()

if [[ $failed -ne 0 ]]; then
    exit "$failed"
fi

if [[ -n "${BAUKIT_GATE_COUNTS:-}" ]]; then
    PYTHONPATH="$repo_root/templates/common/scripts${PYTHONPATH:+:$PYTHONPATH}" \
        python3 "$repo_root/templates/common/__strict__/scripts/gate_counts.py" junit "${reports[@]}"
fi
