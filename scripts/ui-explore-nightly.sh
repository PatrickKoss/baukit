#!/usr/bin/env bash
# Runs `make ui-explore` in two generated web products: one without sign-in, and one whose screens
# it explores signed out and signed in. A finding in the first product does not stop the second.
# Traces land in .ci-gate/ui-explore/<product>/.
set -euo pipefail

# The fixtures' own gate scripts must not write into this step's counts.
counts_file=${BAUKIT_GATE_COUNTS:-}
unset BAUKIT_GATE_COUNTS

repo_root=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo_root"
export CI=true PLAYWRIGHT_BROWSERS_PATH="${PLAYWRIGHT_BROWSERS_PATH:-$repo_root/typescript/.playwright-browsers}"
time_limit=${BAUKIT_UI_EXPLORE_TIME:-10m}
fixture_parent=$repo_root/.generated-fixture/ui-explore
reports=$repo_root/.ci-gate/ui-explore

generate_product() {
    local name=$1
    shift
    cli/target/debug/baukit new "$name" "$@" --dir "$fixture_parent" --baukit-path rust
    corepack pnpm --dir "$fixture_parent/$name/web" install --frozen-lockfile
}

explore_product() {
    local name=$1
    local port=$2
    local product=$fixture_parent/$name status=0
    E2E_WEB_PORT="$port" make -C "$product" -f make/baukit.mk ui-explore UI_EXPLORE_TIME="$time_limit" || status=$?
    if [[ -d "$product/web/reports/ui-explore" ]]; then
        cp -R "$product/web/reports/ui-explore" "$reports/$name"
    fi
    return "$status"
}

cargo build --manifest-path cli/Cargo.toml --bin baukit --target-dir cli/target
corepack pnpm --dir typescript install --frozen-lockfile
scripts/build-fixture-ts-packages.sh
rm -rf "$fixture_parent" "$reports"
mkdir -p "$fixture_parent" "$reports"
generate_product public-fixture --web
generate_product sign-in-fixture --backend --web --auth oidc
corepack pnpm --dir "$fixture_parent/public-fixture/web" exec playwright install chromium

clean_up() {
    trap '' HUP INT TERM
    local running pid
    mapfile -t running < <(jobs -p)
    for pid in "${running[@]}"; do
        kill -- "-$pid" 2>/dev/null || true
    done
    for pid in "${running[@]}"; do
        wait "$pid" 2>/dev/null || true
    done
}
clean_up_and_exit() {
    clean_up
    trap - EXIT
    exit "$1"
}
trap clean_up EXIT
trap 'clean_up_and_exit 129' HUP
trap 'clean_up_and_exit 130' INT
trap 'clean_up_and_exit 143' TERM

set -m
explore_product public-fixture 4173 &
pid_public=$!
explore_product sign-in-fixture 4174 &
pid_sign_in=$!
set +m

failed=()
wait "$pid_public" || failed+=(public-fixture)
wait "$pid_sign_in" || failed+=(sign-in-fixture)
if ((${#failed[@]})); then
    echo "ui-explore-nightly: failed in ${failed[*]}; the traces are in $reports" >&2
    exit 1
fi
[[ -z "$counts_file" ]] || echo "checked 2 products" >>"$counts_file"
