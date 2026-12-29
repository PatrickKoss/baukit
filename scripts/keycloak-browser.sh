#!/usr/bin/env bash
set -euo pipefail

# Runs the generated Keycloak login theme, the device sign-in of @baukit/auth-node and the sign-ins
# of @baukit/auth-web that span two tabs in Chromium against real Keycloak containers. Needs Docker.
# The browsers run through loopback_relay.py, because Chromium aborts requests with
# ERR_NETWORK_CHANGED when another lane or gate creates or removes a Docker network.
repo_root=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo_root"
# shellcheck source=scripts/own-session.sh
. scripts/own-session.sh
auth_node=typescript/packages/auth-node
workspace=$repo_root/.generated-fixture/keycloak-browser
product=$workspace/keycloak-theme-fixture
log=$workspace/theme.log
keep_info=$workspace/keycloak-26-8-4.env
admin_username=theme-administrator
admin_password=theme-development-password
export PLAYWRIGHT_BROWSERS_PATH="${PLAYWRIGHT_BROWSERS_PATH:-${XDG_CACHE_HOME:-$HOME/.cache}/ms-playwright}"
unset DISPLAY WAYLAND_DISPLAY

if [[ "${BAUKIT_CLI_BUILT:-0}" != 1 ]]; then
    cargo build --manifest-path cli/Cargo.toml --bin baukit --target-dir cli/target
fi
if [[ "${BAUKIT_TYPESCRIPT_BUILT:-0}" != 1 ]]; then
    corepack pnpm --dir typescript install --frozen-lockfile
    corepack pnpm --dir typescript exec turbo run build --filter @baukit/auth-node --filter @baukit/auth-web
fi

chromium_present() {
    node -e '
const { existsSync } = require("node:fs");
const { createRequire } = require("node:module");
const { basename, dirname, join } = require("node:path");
const pkg = join(process.argv[1], "typescript/packages/auth-node/package.json");
const pw = createRequire(pkg)("@playwright/test");
const chromium = pw.chromium.executablePath();
let dir = dirname(chromium);
while (dir !== dirname(dir) && !basename(dir).startsWith("chromium-")) {
  dir = dirname(dir);
}
const headlessDir = basename(dir).startsWith("chromium-")
  ? join(dirname(dir), basename(dir).replace(/^chromium-/, "chromium_headless_shell-"))
  : null;
process.exit(existsSync(chromium) && (headlessDir === null || existsSync(headlessDir)) ? 0 : 1);
' "$repo_root"
}

if ! chromium_present; then
    mkdir -p "$PLAYWRIGHT_BROWSERS_PATH"
    if command -v flock >/dev/null 2>&1; then
        (
            flock 9
            if ! chromium_present; then
                corepack pnpm --dir "$auth_node" exec playwright install chromium
            fi
        ) 9>"$PLAYWRIGHT_BROWSERS_PATH/.install.lock"
    else
        corepack pnpm --dir "$auth_node" exec playwright install chromium
    fi
fi

cleanup() {
    trap '' HUP INT TERM
    local status=$1
    if [[ -f "$keep_info" ]]; then
        local KEYCLOAK_26_8_4_URL=""
        local KEYCLOAK_26_8_4_PROJECT=""
        local KEYCLOAK_26_8_4_IMAGE=""
        local KEYCLOAK_26_8_4_COMPOSE=""
        # shellcheck source=/dev/null
        source "$keep_info"
        if [[ -n "$KEYCLOAK_26_8_4_PROJECT" && -n "$KEYCLOAK_26_8_4_COMPOSE" && -d "$product" ]]; then
            if ! (
                cd "$product"
                in_own_session env KEYCLOAK_IMAGE="$KEYCLOAK_26_8_4_IMAGE" docker compose \
                    -f compose.yaml -f "$KEYCLOAK_26_8_4_COMPOSE" \
                    -p "$KEYCLOAK_26_8_4_PROJECT" down --volumes --remove-orphans >/dev/null
            ); then
                echo "keycloak-browser.sh: the compose project $KEYCLOAK_26_8_4_PROJECT was not removed" >&2
                [[ $status -ne 0 ]] || status=1
            fi
        fi
        rm -f "$keep_info" "${KEYCLOAK_26_8_4_COMPOSE:-}"
    fi
    trap - EXIT
    exit "$status"
}
trap 'cleanup "$?"' EXIT
trap 'cleanup 129' HUP
trap 'cleanup 130' INT
trap 'cleanup 143' TERM

# The product has no web/, like a product whose web app is the Expo build, and keeps Playwright
# in e2e/.
rm -rf "$workspace"
mkdir -p "$workspace"
cli/target/debug/baukit new "$(basename "$product")" --backend --mobile --pwa --auth oidc \
    --dir "$workspace" --baukit-path rust
mkdir -p "$product/e2e/node_modules/@playwright"
ln -s "$(realpath "$auth_node/node_modules/@playwright/test")" "$product/e2e/node_modules/@playwright/test"

(
    cd "$product"
    KEYCLOAK_ADMIN_USERNAME="$admin_username" KEYCLOAK_ADMIN_PASSWORD="$admin_password" \
        KEYCLOAK_TEST_USERNAME=test KEYCLOAK_TEST_PASSWORD=development-password \
        KEYCLOAK_KEEP_26_8_4_INFO="$keep_info" \
        KEYCLOAK_BROWSER_RUNNER="$repo_root/scripts/loopback_relay.py" \
        sh scripts/test-keycloak-theme-patches.sh
) | tee "$log"

# shellcheck source=/dev/null
source "$keep_info"

BAUKIT_KEYCLOAK_URL="$KEYCLOAK_26_8_4_URL" \
BAUKIT_KEYCLOAK_ADMIN="$admin_username" \
BAUKIT_KEYCLOAK_ADMIN_PASSWORD="$admin_password" \
    python3 scripts/loopback_relay.py --port "${KEYCLOAK_26_8_4_URL##*:}" -- \
    node "$auth_node/scripts/keycloak-conformance.mjs"

second_tab_log=$workspace/second-tab.log
bash scripts/keycloak-second-tab.sh | tee "$second_tab_log"

scenarios=$(grep -c '^PASS .*' "$log")
if [[ -n "${BAUKIT_GATE_COUNTS:-}" ]]; then
    {
        echo "checked $scenarios login theme scenarios"
        echo "checked $(grep -c '^PASS .*' "$second_tab_log") sign-ins over two tabs"
        echo "checked 1 device sign-in"
    } >>"$BAUKIT_GATE_COUNTS"
fi
