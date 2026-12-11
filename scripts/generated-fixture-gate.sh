#!/usr/bin/env bash
set -euo pipefail

# Match the generated-fixture matrix in .github/workflows/ci.yml.
export CI=true CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-6} VITEST_MAX_WORKERS=${VITEST_MAX_WORKERS:-4}
repo_root=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo_root"
# shellcheck source=scripts/fixture-cargo.sh
. scripts/fixture-cargo.sh
# shellcheck source=scripts/nextest-postgres.sh
. scripts/nextest-postgres.sh
fixture_parent="$repo_root/.generated-fixture/flavors"
export PLAYWRIGHT_BROWSERS_PATH="${PLAYWRIGHT_BROWSERS_PATH:-$repo_root/typescript/.playwright-browsers}"

# The fixture step is granted few cores and shares the host, so nextest follows the grant.
fixture_test_threads=${BAUKIT_GATE_WORKERS:-4}
require_pinned_nextest generated-fixture-gate
trap remove_shared_postgres EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# Each backend flavor's tests, Docker-gated ones included, against the lane's shared PostgreSQL
# server, then the doctests nextest skips. The MCP tool_drift test runs on its own below.
fixture_backend_tests() {
    local filter=()
    if "$mcp"; then filter=(-E "not binary_id($name-mcp::tool_drift)"); fi
    if [[ -z "$shared_postgres_container" ]]; then
        start_shared_postgres generated-fixture-gate.sh \
            "baukit-fixture-postgres-${BAUKIT_FIXTURE_BUILD_NAME:-flavors}-$$"
    fi
    fixture_cargo nextest run --manifest-path "$fixture/backend/Cargo.toml" --workspace \
        --all-targets --run-ignored all --test-threads "$fixture_test_threads" "${filter[@]}"
    fixture_cargo test --manifest-path "$fixture/backend/Cargo.toml" --workspace --doc
}

cargo build --manifest-path cli/Cargo.toml --bin baukit --target-dir cli/target
prepare_fixture_build_dir
if [[ "${BAUKIT_TYPESCRIPT_BUILT:-0}" != 1 ]]; then
    corepack pnpm --dir typescript install --frozen-lockfile
    scripts/build-fixture-ts-packages.sh
fi

flavors=(backend web mobile mobile-pwa mobile-pwa-auth combined mcp auth clerk workos platform-standalone platform)
if (($#)); then flavors=("$@"); fi
tla2tools_jar="${BAUKIT_TOOLS_DIR:-$repo_root/.tools}/bin/tla2tools"
if printf '%s\n' "${flavors[@]}" | grep -q '^platform'; then
    scripts/install-deploy-tools.sh --only tla2tools
fi
report_flavor() {
    if [[ -n "${previous:-}" ]]; then echo "Fixture flavor $previous took $((SECONDS - flavor_started)) s"; fi
}
previous=""
flavor_started=$SECONDS
for flavor in "${flavors[@]}"; do
    claim_fixture_flavor "$flavor" || continue
    report_flavor
    previous=$flavor
    flavor_started=$SECONDS
    backend=false mobile=false web=false mcp=false
    name=fixture
    # A flavor whose client trees equal those of `tests_in` leaves the test suites to that flavor.
    tests_in=""
    case "$flavor" in
        backend) flags=(--backend); backend=true tests_in=combined ;;
        web) flags=(--web); web=true tests_in=combined ;;
        mobile) flags=(--mobile); name="mobile-fixture"; mobile=true tests_in=combined ;;
        mobile-pwa) flags=(--mobile --pwa); mobile=true ;;
        mobile-pwa-auth) flags=(--backend --mobile --pwa --auth oidc); name="mobile-pwa-auth-fixture"; backend=true mobile=true ;;
        combined) flags=(--backend --mobile --web); backend=true mobile=true web=true ;;
        mcp) flags=(--backend --mcp --auth oidc); backend=true mcp=true ;;
        auth) flags=(--backend --mobile --web --worker --auth oidc --mcp); name=long-product-name-fixture; backend=true mobile=true web=true mcp=true ;;
        clerk|workos) flags=(--backend --mobile --web --auth "$flavor" --mcp); name="$flavor-provider-fixture"; backend=true mobile=true web=true mcp=true ;;
        platform-standalone) flags=(--backend --platform --web); name=platform-standalone-fixture; backend=true web=true ;;
        platform) flags=(--backend --platform --worker --web --auth oidc); name=platform-fixture; backend=true web=true ;;
        *) echo "unknown fixture flavor: $flavor" >&2; exit 2 ;;
    esac
    echo "Checking generated fixture: $flavor"
    fresh_fixture_dir "$fixture_parent/$flavor"
    cli/target/debug/baukit new "$name" "${flags[@]}" --dir "$fixture_parent/$flavor" --baukit-path rust
    fixture="$fixture_parent/$flavor/$name"
    if [[ -n "$tests_in" ]]; then
        # Prove the skipped suites run in combined: its client trees must match, except the files
        # mobile's own checks below cover.
        covering="$fixture_parent/$flavor-$tests_in"
        fresh_fixture_dir "$covering"
        cli/target/debug/baukit new "$name" --backend --mobile --web --dir "$covering" --baukit-path rust
        for client in backend web mobile; do
            if [[ -d "$fixture/$client" ]]; then
                diff -r -x privacy-manifest.json -x qa "$fixture/$client" "$covering/$name/$client"
            fi
        done
    fi
    # The fixture sits inside this checkout; stop mise at its parent so it reads only the fixture's mise.toml.
    mise_ceiling="$fixture_parent/$flavor"
    MISE_CEILING_PATHS="$mise_ceiling" mise trust --quiet "$fixture/mise.toml"
    for step in workflow-lint secret-scan osv python-lint shell-lint; do
        (cd "$fixture" && MISE_CEILING_PATHS="$mise_ceiling" mise exec -- sh scripts/repo-lint.sh "$step")
    done
    if "$backend"; then
        fixture_cargo fmt --manifest-path "$fixture/backend/Cargo.toml" --all --check
        fixture_cargo clippy --manifest-path "$fixture/backend/Cargo.toml" --all-targets -- -D warnings
        if [[ -z "$tests_in" ]]; then
            fixture_backend_tests
        fi
        helm lint --strict deploy/chart/baukit-app -f "$fixture/deploy/values.yaml"
        helm template "$name" deploy/chart/baukit-app -f "$fixture/deploy/values.yaml" >/dev/null
        python3 scripts/check-gitops-fixture.py "$fixture"
        (cd "$fixture" && "$repo_root/cli/target/debug/baukit" check architecture)
        python3 scripts/check-deploy-values.py "$fixture" deploy/chart/baukit-app
        python3 "$fixture/scripts/gitops-pins.test.py"
        python3 "$fixture/scripts/release-dry-run.test.py"
    fi
    if [[ "$flavor" == platform* ]]; then
        cp "$fixture/generated/openapi.d.ts" "$fixture_parent/$flavor/openapi-before.d.ts"
        (cd "$fixture" && sh scripts/openapi-client.sh)
        diff -u "$fixture_parent/$flavor/openapi-before.d.ts" "$fixture/generated/openapi.d.ts"
        helm template "$name" deploy/chart/baukit-app -f "$fixture/deploy/values.yaml" > "$fixture_parent/$flavor/platform-rendered.yaml"
        if grep -q 'PLATFORM__RECEIVER_SECRET\|PLATFORM__PREVIOUS_RECEIVER_SECRET' "$fixture_parent/$flavor/platform-rendered.yaml"; then
            echo "standalone platform values unexpectedly inject receiver secrets" >&2
            exit 1
        fi
        # The trace build of this backend runs a sync and job workload; a rejected trace fails the flavor.
        BAUKIT_BIN="$repo_root/cli/target/debug/baukit" TLA2TOOLS_JAR="$tla2tools_jar" \
            scripts/trace-e2e.sh run "$fixture" "$fixture_parent/$flavor/traces" fixture-gate
    fi
    if "$web"; then
        corepack pnpm --dir "$fixture/web" install --frozen-lockfile
        corepack pnpm --dir "$fixture/web" exec knip --production --no-progress
        corepack pnpm --dir "$fixture/web" build
        corepack pnpm --dir "$fixture/web" lint
        (cd "$fixture" && "$repo_root/cli/target/debug/baukit" generate dockerfile --check)
        if [[ "$flavor" == web ]]; then
            sh "$fixture/web/scripts/image-smoke.sh"
        fi
        if [[ -z "$tests_in" ]]; then
            corepack pnpm --dir "$fixture/web" run test:coverage
            corepack pnpm --dir "$fixture/web" run test:scripts
            scripts/with-loopback-network.sh sh scripts/check-web-headers.sh "$fixture/web"
            corepack pnpm --dir "$fixture/web" exec playwright install chromium
            scripts/with-loopback-network.sh corepack pnpm --dir "$fixture/web" run test:e2e --project=desktop-chromium
        fi
    fi
    if "$mobile"; then
        corepack pnpm --dir "$fixture/mobile" install --frozen-lockfile
        corepack pnpm --dir "$fixture/mobile" exec knip --production --no-progress
        # Expo API "expected" versions move with upstream releases and the release-age cooldown blocks following them.
        EXPO_OFFLINE=1 corepack pnpm --dir "$fixture/mobile" exec expo install --check
        corepack pnpm --dir "$fixture/mobile" run typecheck
        corepack pnpm --dir "$fixture/mobile" lint
        if [[ -z "$tests_in" ]]; then
            corepack pnpm --dir "$fixture/mobile" run test:coverage
        else
            corepack pnpm --dir "$fixture/mobile" exec jest src/privacy-manifest.test.ts
        fi
    fi
    if [[ "$flavor" == clerk || "$flavor" == workos ]]; then
        corepack pnpm --dir "$fixture/web" run check:bundle
        (cd "$fixture/mobile" && node --test scripts/check-production-bundle.test.mjs)
        corepack pnpm --dir "$fixture/mobile" run check:bundle
    fi
    if "$web" || "$mobile"; then
        client=mobile
        if "$web"; then client=web; fi
        git -C "$fixture" init --quiet
        git -C "$fixture" add --all
        corepack pnpm --dir "$fixture/$client" exec baukit-format
        corepack pnpm --dir "$fixture/$client" exec baukit-lint-audit
        rm -rf "$fixture/.git"
    fi
    if [[ "$flavor" == mobile-pwa || "$flavor" == mobile-pwa-auth ]]; then
        corepack pnpm --dir "$fixture/mobile" exec expo export --platform web --max-workers 4
        corepack pnpm --dir "$fixture/mobile" run build:sw
        corepack pnpm --dir "$fixture/mobile" run build:sw:check
        corepack pnpm --dir "$fixture/mobile" run csp
    fi
    if [[ "$flavor" == auth || "$flavor" == clerk || "$flavor" == workos ]]; then
        fixture_cargo build --manifest-path "$fixture/backend/Cargo.toml" -p "$name-bin" --bins
        python3 scripts/web-session-stack.py "$fixture"
    fi
    if "$mcp"; then
        fixture_cargo test --manifest-path "$fixture/backend/Cargo.toml" -p "$name-mcp" --test tool_drift
    fi
    if [[ "$flavor" == auth ]]; then
        python3 scripts/mcp-remote-smoke.py "$fixture"
    fi
done
report_flavor
