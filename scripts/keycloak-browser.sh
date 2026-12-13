#!/usr/bin/env bash
set -euo pipefail

# Runs the generated Keycloak login theme and the device sign-in of @baukit/auth-node in Chromium
# against real Keycloak containers. Needs Docker.
repo_root=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo_root"
auth_node=typescript/packages/auth-node
workspace=$repo_root/.generated-fixture/keycloak-browser
product=$workspace/keycloak-theme-fixture
log=$workspace/theme.log
export PLAYWRIGHT_BROWSERS_PATH="${PLAYWRIGHT_BROWSERS_PATH:-$repo_root/typescript/.playwright-browsers}"

if [[ "${BAUKIT_CLI_BUILT:-0}" != 1 ]]; then
    cargo build --manifest-path cli/Cargo.toml --bin baukit --target-dir cli/target
fi
if [[ "${BAUKIT_TYPESCRIPT_BUILT:-0}" != 1 ]]; then
    corepack pnpm --dir typescript install --frozen-lockfile
    corepack pnpm --dir typescript exec turbo run build --filter @baukit/auth-node
fi
corepack pnpm --dir "$auth_node" exec playwright install chromium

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
    KEYCLOAK_ADMIN_USERNAME=admin KEYCLOAK_ADMIN_PASSWORD=admin \
        KEYCLOAK_TEST_USERNAME=test KEYCLOAK_TEST_PASSWORD=development-password \
        sh scripts/test-keycloak-theme-patches.sh
) | tee "$log"
node "$auth_node/scripts/keycloak-conformance.mjs"

scenarios=$(grep -c '^PASS .*' "$log")
if [[ -n "${BAUKIT_GATE_COUNTS:-}" ]]; then
    echo "checked $scenarios login theme scenarios" >>"$BAUKIT_GATE_COUNTS"
    echo "checked 1 device sign-in" >>"$BAUKIT_GATE_COUNTS"
fi
