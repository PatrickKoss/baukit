#!/usr/bin/env bash
set -euo pipefail

# The fixtures' own gate scripts must not write into this step's counts.
counts_file=${BAUKIT_GATE_COUNTS:-}
unset BAUKIT_GATE_COUNTS
flavors_run=0

# Match the generated-fixture matrix in .github/workflows/ci.yml.
export CI=true CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-6} VITEST_MAX_WORKERS=${VITEST_MAX_WORKERS:-4}
repo_root=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo_root"
# shellcheck source=scripts/fixture-cargo.sh
. scripts/fixture-cargo.sh
# shellcheck source=scripts/own-session.sh
. scripts/own-session.sh
# shellcheck source=scripts/nextest-postgres.sh
. scripts/nextest-postgres.sh
# shellcheck source=scripts/fixture-branches.sh
. scripts/fixture-branches.sh
# shellcheck source=deploy/lib/tools.sh
. deploy/lib/tools.sh
with_pyyaml() (
    baukit_use_tools "$repo_root" pyyaml
    "$@"
)
fixture_parent="$repo_root/.generated-fixture/flavors"
# shellcheck source=scripts/playwright-browsers.sh
. scripts/playwright-browsers.sh
case "$PLAYWRIGHT_BROWSERS_PATH" in
    /*) ;;
    *) PLAYWRIGHT_BROWSERS_PATH="$repo_root/$PLAYWRIGHT_BROWSERS_PATH" ;;
esac
export PLAYWRIGHT_BROWSERS_PATH

playwright_chromium_present() {
    node -e '
const { existsSync } = require("node:fs");
const { createRequire } = require("node:module");
const { basename, dirname, join } = require("node:path");
const pkg = join(process.argv[1], "package.json");
const pw = createRequire(pkg)("@playwright/test");
const chromium = pw.chromium.executablePath();
let dir = dirname(chromium);
while (dir !== dirname(dir) && !basename(dir).startsWith("chromium-")) {
  dir = dirname(dir);
}
const hasChromeDir = basename(dir).startsWith("chromium-");
const headlessDir = hasChromeDir
  ? join(dirname(dir), basename(dir).replace(/^chromium-/, "chromium_headless_shell-"))
  : null;
const complete = (root) => existsSync(join(root, "INSTALLATION_COMPLETE"));
const present =
  existsSync(chromium) &&
  (!hasChromeDir || complete(dir)) &&
  (headlessDir === null || (existsSync(headlessDir) && complete(headlessDir)));
process.exit(present ? 0 : 1);
' "$1"
}

ensure_playwright_chromium() {
    local web_dir=$1
    if playwright_chromium_present "$web_dir"; then
        return 0
    fi
    mkdir -p "$PLAYWRIGHT_BROWSERS_PATH"
    (
        flock 9
        if ! playwright_chromium_present "$web_dir"; then
            corepack pnpm --dir "$web_dir" exec playwright install chromium
        fi
    ) 9>"$PLAYWRIGHT_BROWSERS_PATH/.install.lock"
}

# The fixture step is granted few cores and shares the host, so the flavor's branches split the grant.
fixture_workers=${BAUKIT_GATE_WORKERS:-$CARGO_BUILD_JOBS}
only_image=${BAUKIT_FIXTURE_ONLY_IMAGE:-0}
skip_image=${BAUKIT_FIXTURE_SKIP_IMAGE:-0}
if [[ "$only_image" == 1 && "$skip_image" == 1 ]]; then
    echo "BAUKIT_FIXTURE_ONLY_IMAGE and BAUKIT_FIXTURE_SKIP_IMAGE cannot both be 1" >&2
    exit 2
fi
nextest_checked=0
ensure_pinned_nextest() {
    if [[ "$nextest_checked" != 1 ]]; then
        require_pinned_nextest generated-fixture-gate
        nextest_checked=1
    fi
}
shared_stack_info=""
teardown_shared_stack() {
    if [[ -n "${shared_stack_info:-}" && -f "$shared_stack_info" ]]; then
        in_own_session python3 scripts/web-session-stack.py --teardown-stack "$shared_stack_info"
    fi
    shared_stack_info=""
}
clean_up() {
    trap '' HUP INT TERM
    stop_fixture_branches
    teardown_shared_stack || true
    remove_shared_postgres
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

# The backend branch builds with cargo while the client branches run node tools, so the backend
# takes half of the grant and the clients share the rest, each at least one worker.
split_fixture_workers() {
    local clients=0 rest=$fixture_workers
    if "$web"; then clients=$((clients + 1)); fi
    if "$mobile"; then clients=$((clients + 1)); fi
    backend_workers=$fixture_workers client_workers=1
    if "$backend" && ((clients)); then
        backend_workers=$(((fixture_workers + 1) / 2))
        rest=$((fixture_workers - backend_workers))
    fi
    if ((clients)); then
        client_workers=$(((rest + clients - 1) / clients))
    fi
    if ((client_workers < 1)); then client_workers=1; fi
}

# The lane's PostgreSQL server starts here, not in the backend branch, so the EXIT trap of this
# shell knows its name and later flavors reuse it.
ensure_shared_postgres() {
    if [[ -z "$shared_postgres_container" ]]; then
        start_shared_postgres generated-fixture-gate.sh \
            "baukit-fixture-postgres-${BAUKIT_FIXTURE_BUILD_NAME:-flavors}-$$-$(od -An -N4 -tx1 /dev/urandom | tr -d '[:space:]')"
    fi
}

# Computes per-client targeted test plans by diffing `$fixture` against `$covering/$name`.
# Writes shell variable assignments to `$plan_file` so all parallel branches share the exact plan.
plan_fixture_diff_tests() {
    local cur_root=$1 ref_root=$2 app_name=$3 has_mcp=$4 plan_file=$5
    python3 - "$cur_root" "$ref_root" "$app_name" "$has_mcp" >"$plan_file" <<'PY'
import re
import shlex
import sys
from pathlib import Path

cur_root, ref_root = Path(sys.argv[1]), Path(sys.argv[2])
app_name, has_mcp = sys.argv[3], sys.argv[4] == "true"
TEST_RE = re.compile(r"\.test\.[cm]?[jt]sx?$")


def diff_files(cur: Path, ref: Path, ignore_prefixes: tuple[str, ...] = ()) -> tuple[list[str], list[str]]:
    def walk(base: Path) -> dict[str, bytes]:
        if not base.is_dir():
            return {}
        found: dict[str, bytes] = {}
        for path in base.rglob("*"):
            if not path.is_file():
                continue
            rel = path.relative_to(base).as_posix()
            if any(rel == pre or rel.startswith(pre + "/") for pre in ignore_prefixes):
                continue
            found[rel] = path.read_bytes()
        return found

    cur_files, ref_files = walk(cur), walk(ref)
    changed = sorted(rel for rel, data in cur_files.items() if ref_files.get(rel) != data)
    removed = sorted(set(ref_files) - set(cur_files))
    return changed, removed


def is_backend_non_test_file(rel: str) -> bool:
    name = Path(rel).name
    return (
        rel.endswith(".md")
        or name in (".dockerignore", "Dockerfile", "image-smoke.env")
        or name.startswith("Dockerfile.")
    )


def plan_backend() -> tuple[str, str]:
    cur, ref = cur_root / "backend", ref_root / "backend"
    if not cur.is_dir():
        return "skip", ""
    changed, removed = diff_files(cur, ref, ignore_prefixes=("target",))
    if not changed and not removed:
        return "skip", ""
    # Any removed file that is not provably non-test-affecting fails closed to full.
    for rel in removed:
        if not is_backend_non_test_file(rel):
            return "full", ""
    terms: set[str] = set()
    for rel in changed:
        if is_backend_non_test_file(rel):
            continue
        if rel == "openapi.json":
            terms.add("test(/^openapi_drift::/)")
            continue
        if rel == "tests/tool_drift.rs" and has_mcp:
            # tool_drift runs explicitly in backend_checks below.
            continue
        if rel.startswith("tests/"):
            parts = rel.split("/")
            if len(parts) == 2 and parts[1].endswith(".rs"):
                stem = parts[1][:-3]
                if stem not in ("main", "tool_drift"):
                    terms.add(f"test(/^{stem}::/)")
                    continue
            elif len(parts) >= 3 and parts[1] not in ("support", "snapshots", "fixtures"):
                terms.add(f"test(/^{parts[1]}::/)")
                continue
            elif rel.startswith("tests/snapshots/"):
                match = re.match(r"tests/snapshots/integration__([^_]+(?:_[^_]+)*?)__", rel)
                if match:
                    terms.add(f"test(/^{match.group(1)}::/)")
                    continue
        # Any unmapped file (crates/**, Cargo.toml, Cargo.lock, migrations/**,
        # tests/main.rs, tests/support/*, tests/fixtures/*, etc.) fails closed to full.
        return "full", ""
    if not terms:
        return "skip", ""
    expr = " | ".join(sorted(terms))
    if has_mcp:
        expr = f"({expr}) & not binary_id({app_name}-mcp::tool_drift)"
    return "targeted", expr


def is_ts_non_unit_test_file(rel: str) -> bool:
    name = Path(rel).name
    return (
        rel.endswith(".md")
        or name in (".env.example", ".gitignore", "knip.json")
        or rel.startswith(("docs/", "public/", "scripts/", "nginx/", "e2e/"))
    )


def is_ts_global_config(rel: str) -> bool:
    name = Path(rel).name
    return (
        name
        in (
            "package.json",
            "pnpm-lock.yaml",
            "pnpm-workspace.yaml",
            "metro.config.js",
            "app.json",
            "app.config.ts",
            "app.config.js",
        )
        or name.startswith(("tsconfig", "vitest.config.", "jest.config."))
    )


def plan_ts_client(
    subdir: str, *, ignore_prefixes: tuple[str, ...] = (), always_include: tuple[str, ...] = ()
) -> tuple[str, list[str], bool, bool, bool]:
    cur, ref = cur_root / subdir, ref_root / subdir
    if not cur.is_dir():
        return "skip", [], False, False, False
    changed, removed = diff_files(cur, ref, ignore_prefixes=ignore_prefixes)
    if not changed and not removed:
        return "skip", [], False, False, False
    touched = changed + removed
    headers = any(rel.startswith(("nginx/", "csp/")) for rel in touched)
    e2e = any(
        rel.startswith("e2e/")
        and not rel.startswith(("e2e/screenshots/", "e2e/stack/"))
        and rel != "e2e/qa.config.ts"
        for rel in touched
    )
    screenshots = any(
        rel.startswith("e2e/screenshots/") or rel.startswith("e2e/playwright.config")
        for rel in touched
    )
    all_tests = sorted(
        path.relative_to(cur).as_posix()
        for path in cur.rglob("*")
        if path.is_file()
        and TEST_RE.search(path.name)
        and not path.relative_to(cur).as_posix().startswith("scripts/")
    )
    test_bodies = {
        test_rel: (cur / test_rel).read_text(encoding="utf-8", errors="ignore")
        for test_rel in all_tests
    }
    matched_tests: set[str] = set()
    # Any removed file that is not provably outside unit-test scope fails closed to full.
    for rel in removed:
        if is_ts_non_unit_test_file(rel):
            continue
        return "full", [], headers, e2e, screenshots
    for rel in changed:
        if is_ts_non_unit_test_file(rel):
            continue
        if is_ts_global_config(rel):
            return "full", [], headers, e2e, screenshots
        if TEST_RE.search(Path(rel).name):
            matched_tests.add(rel)
            continue
        if (
            rel == "privacy-manifest.json"
            and "src/privacy-manifest.test.ts" in always_include
            and (cur / "src/privacy-manifest.test.ts").is_file()
        ):
            matched_tests.add("src/privacy-manifest.test.ts")
            continue
        if rel.startswith(("src/", "app/", "csp/")) and rel.endswith(
            (".ts", ".tsx", ".js", ".jsx", ".json")
        ):
            stem = Path(rel).stem
            if stem == "index":
                return "full", [], headers, e2e, screenshots
            pattern = re.compile(rf"['\"](?:[^'\"]*/)?{re.escape(stem)}(?:\.[a-z]+)?['\"]")
            file_matches = {
                test_rel for test_rel, body in test_bodies.items() if pattern.search(body)
            }
            if not file_matches:
                return "full", [], headers, e2e, screenshots
            matched_tests.update(file_matches)
            continue
        # Any other unknown changed file fails closed to full.
        return "full", [], headers, e2e, screenshots
    selected = set(matched_tests)
    for test_rel in always_include:
        if (cur / test_rel).is_file():
            selected.add(test_rel)
    return "targeted", sorted(selected), headers, e2e, screenshots


def emit_array(name: str, items: list[str]) -> None:
    joined = " ".join(shlex.quote(item) for item in items)
    print(f"{name}=({joined})")


b_mode, b_filter = plan_backend()
w_mode, w_tests, w_headers, w_e2e, w_shots = plan_ts_client("web")
m_mode, m_tests, _, _, _ = plan_ts_client(
    "mobile",
    ignore_prefixes=("scripts/qa",),
    always_include=("src/privacy-manifest.test.ts",),
)
print(f"diff_backend_mode={shlex.quote(b_mode)}")
print(f"diff_backend_filter={shlex.quote(b_filter)}")
print(f"diff_web_mode={shlex.quote(w_mode)}")
emit_array("diff_web_tests", w_tests)
print(f"diff_web_headers={'true' if w_headers else 'false'}")
print(f"diff_web_e2e={'true' if w_e2e else 'false'}")
print(f"diff_web_screenshots={'true' if w_shots else 'false'}")
print(f"diff_mobile_mode={shlex.quote(m_mode)}")
emit_array("diff_mobile_tests", m_tests)
PY
}

# Each backend flavor's tests, Docker-gated ones included, against the lane's shared PostgreSQL
# server, then the doctests nextest skips. The MCP tool_drift test runs on its own below.
fixture_backend_tests() {
    local filter=()
    if [[ -n "${1:-}" ]]; then
        filter=(-E "$1")
    elif "$mcp"; then
        filter=(-E "not binary_id($name-mcp::tool_drift)")
    fi
    fixture_cargo nextest run --manifest-path "$fixture/backend/Cargo.toml" --workspace \
        --all-targets --run-ignored all --no-fail-fast \
        --test-threads "$backend_workers" "${filter[@]}"
    if [[ -z "${1:-}" ]]; then
        fixture_cargo test --manifest-path "$fixture/backend/Cargo.toml" --workspace --doc
    fi
}

# Runs before the branches, because the web and mobile type checks read the file it writes.
check_openapi_client() {
    cp "$fixture/generated/openapi.d.ts" "$fixture_parent/$flavor/openapi-before.d.ts"
    (cd "$fixture" && sh scripts/openapi-client.sh)
    diff -u "$fixture_parent/$flavor/openapi-before.d.ts" "$fixture/generated/openapi.d.ts"
}

# The branches below run at the same time. None writes a file another one reads: the
# backend branch writes backend/target and baukit-rust/, the web and
# mobile branches their own node_modules and build output, the image branch only Docker objects, and
# the browser checks run in their own loopback network namespaces.
backend_checks() {
    export CARGO_BUILD_JOBS=$backend_workers
    fixture_cargo fmt --manifest-path "$fixture/backend/Cargo.toml" --all --check
    fixture_cargo clippy --manifest-path "$fixture/backend/Cargo.toml" --all-targets -- -D warnings
    if [[ "$backend_tests_mode" == full ]]; then
        fixture_backend_tests
    elif [[ "$backend_tests_mode" == targeted ]]; then
        echo "Diff against $tests_in selected backend filter: $diff_backend_filter"
        fixture_backend_tests "$diff_backend_filter"
    fi
    helm lint --strict deploy/chart/baukit-app -f "$fixture/deploy/values.yaml"
    helm template "$name" deploy/chart/baukit-app -f "$fixture/deploy/values.yaml" >/dev/null
    with_pyyaml python3 scripts/check-gitops-fixture.py "$fixture"
    (cd "$fixture" && "$repo_root/cli/target/debug/baukit" check architecture)
    with_pyyaml python3 scripts/check-deploy-values.py "$fixture" deploy/chart/baukit-app
    fixture_cargo build --manifest-path "$fixture/backend/Cargo.toml" -p "$name-bin" --bins
    with_pyyaml python3 scripts/check-deploy-config.py "$fixture" deploy/chart/baukit-app "$fixture/backend/target/debug"
    python3 "$fixture/scripts/gitops-pins.test.py"
    python3 "$fixture/scripts/release-dry-run.test.py"
    python3 "$fixture/scripts/backend-image-inputs.test.py"
    python3 "$fixture/scripts/backend-image-smoke.test.py"
    python3 "$fixture/scripts/rust-builder.test.py"
    if [[ "$flavor" == platform* ]]; then
        helm template "$name" deploy/chart/baukit-app -f "$fixture/deploy/values.yaml" > "$fixture_parent/$flavor/platform-rendered.yaml"
        if grep -q 'PLATFORM__RECEIVER_SECRET\|PLATFORM__PREVIOUS_RECEIVER_SECRET' "$fixture_parent/$flavor/platform-rendered.yaml"; then
            echo "standalone platform values unexpectedly inject receiver secrets" >&2
            exit 1
        fi
        # The trace build of this backend runs a sync and job workload; a rejected trace fails the flavor.
        BAUKIT_BIN="$repo_root/cli/target/debug/baukit" TLA2TOOLS_JAR="$tla2tools_jar" \
            scripts/trace-e2e.sh run "$fixture" "$fixture_parent/$flavor/traces" fixture-gate
    fi
    if "$mcp"; then
        fixture_cargo test --manifest-path "$fixture/backend/Cargo.toml" -p "$name-mcp" --test tool_drift
    fi
}

image_checks() {
    sh "$fixture/scripts/backend-image-smoke.sh" "$shared_postgres_container"
    if [[ "$flavor" == auth ]]; then python3 scripts/backend-profile-smoke.py "$fixture"; fi
}

web_checks() {
    export VITEST_MAX_WORKERS=$client_workers E2E_WORKERS=$client_workers
    if [[ "$format_client" != web ]]; then install_fixture_node_modules "$fixture/web"; fi
    corepack pnpm --dir "$fixture/web" exec knip --production --no-progress
    corepack pnpm --dir "$fixture/web" build
    corepack pnpm --dir "$fixture/web" lint
    (cd "$fixture" && "$repo_root/cli/target/debug/baukit" generate dockerfile --check)
    if [[ "$flavor" == web || ( "$flavor" == auth && "$skip_image" != 1 ) ]]; then
        sh "$fixture/web/scripts/image-smoke.sh"
    fi
    if [[ "$web_tests_mode" == full ]]; then
        corepack pnpm --dir "$fixture/web" run test:coverage
        corepack pnpm --dir "$fixture/web" run test:scripts
        scripts/with-loopback-network.sh sh scripts/check-web-headers.sh "$fixture/web"
        ensure_playwright_chromium "$fixture/web"
        scripts/with-loopback-network.sh corepack pnpm --dir "$fixture/web" run test:e2e --project=desktop-chromium
        sh "$fixture/web/scripts/screenshots.sh"
    elif [[ "$web_tests_mode" == targeted ]]; then
        if ((${#diff_web_tests[@]})); then
            echo "Diff against $tests_in selected ${#diff_web_tests[@]} web tests"
            corepack pnpm --dir "$fixture/web" exec vitest run "${diff_web_tests[@]}"
        fi
        corepack pnpm --dir "$fixture/web" run test:scripts
        if "$diff_web_headers"; then
            scripts/with-loopback-network.sh sh scripts/check-web-headers.sh "$fixture/web"
        fi
        if "$diff_web_e2e"; then
            ensure_playwright_chromium "$fixture/web"
            scripts/with-loopback-network.sh corepack pnpm --dir "$fixture/web" run test:e2e --project=desktop-chromium
        fi
        if "$diff_web_screenshots"; then
            ensure_playwright_chromium "$fixture/web"
            sh "$fixture/web/scripts/screenshots.sh"
        fi
    fi
    if [[ "$flavor" == clerk || "$flavor" == workos ]]; then
        corepack pnpm --dir "$fixture/web" run check:bundle
    fi
}

vendor_web_sign_in_checks() {
    local vendor=$1 hostname="$1.example.invalid"
    local -x EXPO_PUBLIC_CLERK_PUBLISHABLE_KEY EXPO_PUBLIC_WORKOS_CLIENT_ID=client_fixture
    local -x EXPO_PUBLIC_WORKOS_API_HOSTNAME="$hostname"
    EXPO_PUBLIC_CLERK_PUBLISHABLE_KEY="pk_live_$(printf '%s$' "$hostname" | base64)"
    corepack pnpm --dir "$fixture/mobile" exec expo export --platform web --source-maps --max-workers "$client_workers"
    node scripts/mobile-pwa/scan-export.mjs "$fixture/mobile"
    corepack pnpm --dir "$fixture/mobile" run build:sw
    corepack pnpm --dir "$fixture/mobile" run build:sw:check
    corepack pnpm --dir "$fixture/mobile" run csp
    ensure_playwright_browsers
    scripts/with-loopback-network.sh node scripts/mobile-pwa/vendor-sign-in.mjs "$fixture/mobile/dist" "$vendor" "$hostname"
}

mobile_checks() {
    if [[ "$format_client" != mobile ]]; then install_fixture_node_modules "$fixture/mobile"; fi
    corepack pnpm --dir "$fixture/mobile" exec knip --production --no-progress
    # Expo API "expected" versions move with upstream releases and the release-age cooldown blocks following them.
    EXPO_OFFLINE=1 corepack pnpm --dir "$fixture/mobile" exec expo install --check
    corepack pnpm --dir "$fixture/mobile" run typecheck
    corepack pnpm --dir "$fixture/mobile" lint
    if [[ "$mobile_tests_mode" == full ]]; then
        corepack pnpm --dir "$fixture/mobile" run test:coverage --maxWorkers="$client_workers"
        corepack pnpm --dir "$fixture/mobile" run test:scripts
    elif [[ "$mobile_tests_mode" == targeted ]]; then
        if ((${#diff_mobile_tests[@]})); then
            echo "Diff against $tests_in selected ${#diff_mobile_tests[@]} mobile tests"
            corepack pnpm --dir "$fixture/mobile" exec jest --maxWorkers="$client_workers" "${diff_mobile_tests[@]}"
        fi
        corepack pnpm --dir "$fixture/mobile" run test:scripts
    else
        corepack pnpm --dir "$fixture/mobile" exec jest src/privacy-manifest.test.ts
    fi
    if [[ "$flavor" == clerk || "$flavor" == workos ]]; then
        corepack pnpm --dir "$fixture/mobile" run check:bundle
    fi
    local routes="$fixture/mobile/src/routes.ts" generated_routes="$fixture_parent/$flavor/routes.ts"
    if [[ "$flavor" == mobile-pwa-auth ]]; then
        cp "$routes" "$generated_routes"
        node scripts/mobile-pwa/add-invite-page.mjs "$fixture/mobile"
        node scripts/mobile-pwa/add-switch-page.mjs "$fixture/mobile"
    fi
    # The export writes only mobile/dist and mobile/.expo, which mobile/.gitignore keeps out of
    # the baukit-format and baukit-lint-audit run that follows the branches.
    if [[ "$flavor" == mobile-pwa || "$flavor" == mobile-pwa-auth ]]; then
        corepack pnpm --dir "$fixture/mobile" exec expo export --platform web --max-workers "$client_workers"
        corepack pnpm --dir "$fixture/mobile" run build:sw
        corepack pnpm --dir "$fixture/mobile" run build:sw:check
        corepack pnpm --dir "$fixture/mobile" run csp
    fi
    if [[ "$flavor" == mobile-pwa-auth ]]; then
        mv "$generated_routes" "$routes"
        rm -r "$fixture/mobile/app/(tabs)/invite" "$fixture/mobile/app/(tabs)/ticket" \
            "$fixture/mobile/app/(tabs)/switches.tsx"
        ensure_playwright_browsers
        local issuer
        issuer=$(sed -n 's/^EXPO_PUBLIC_OIDC_ISSUER=//p' "$fixture/mobile/.env.example")
        node --test scripts/mobile-pwa/tap-geometry.test.mjs
        node --test scripts/mobile-pwa/axe-findings.test.mjs
        scripts/with-loopback-network.sh node scripts/mobile-pwa-local-data.mjs "$fixture/mobile/dist" "$issuer"
    fi
    if [[ "$flavor" == mobile-pwa-clerk || "$flavor" == mobile-pwa-workos ]]; then
        vendor_web_sign_in_checks "${flavor#mobile-pwa-}"
    fi
}

if [[ "${BAUKIT_CLI_BUILT:-0}" != 1 ]]; then
    cargo build --manifest-path cli/Cargo.toml --bin baukit --target-dir cli/target
fi
prepare_fixture_build_dir
if [[ "${BAUKIT_TYPESCRIPT_BUILT:-0}" != 1 && "$only_image" != 1 ]]; then
    corepack pnpm --dir typescript install --frozen-lockfile
    scripts/build-fixture-ts-packages.sh
fi

flavors=(backend web mobile mobile-pwa mobile-pwa-auth mobile-pwa-clerk mobile-pwa-workos combined mcp auth clerk workos platform-standalone platform)
if (($#)); then flavors=("$@"); fi
tla2tools_jar="${BAUKIT_TOOLS_DIR:-$repo_root/.tools}/bin/tla2tools"
if [[ "$only_image" != 1 ]] && printf '%s\n' "${flavors[@]}" | grep -q '^platform'; then
    scripts/install-deploy-tools.sh --only tla2tools
fi
# Flavors run in parallel lanes and their compose stacks publish host ports, so each flavor gets
# its own offset. Steps of FIXTURE_PORT_STRIDE keep every shifted port (5432, 6379, 8080, 8081,
# 9090, 18081) apart across flavors and off the unshifted defaults that dev stacks use.
FIXTURE_PORT_STRIDE=100
FIXTURE_PORT_FLAVORS=(backend web mobile mobile-pwa mobile-pwa-auth mobile-pwa-clerk mobile-pwa-workos combined mcp auth clerk workos platform-standalone platform)
flavor_port_offset() {
    local index
    for index in "${!FIXTURE_PORT_FLAVORS[@]}"; do
        if [[ "${FIXTURE_PORT_FLAVORS[$index]}" == "$1" ]]; then
            echo $(((index + 1) * FIXTURE_PORT_STRIDE))
            return
        fi
    done
    echo "no port offset for fixture flavor: $1" >&2
    exit 2
}

covering_flags_for() {
    case "$1" in
        combined) covering_flags=(--backend --mobile --web) ;;
        auth) covering_flags=(--backend --mobile --web --worker --auth oidc --mcp) ;;
        *) echo "unknown covering fixture flavor: $1" >&2; exit 2 ;;
    esac
}

report_flavor() {
    if [[ -n "${previous:-}" ]]; then echo "Fixture flavor $previous took $((SECONDS - flavor_started)) s"; fi
}
previous=""
flavor_started=$SECONDS
for flavor in "${flavors[@]}"; do
    claim_fixture_flavor "$flavor" || continue
    report_flavor
    previous=$flavor
    flavors_run=$((flavors_run + 1))
    flavor_started=$SECONDS
    backend=false mobile=false web=false mcp=false
    name=fixture
    # Exact-subset flavors (tests_mode=exact) skip suites proven identical to combined.
    # Diff-deduped flavors (tests_mode=diff) run 100% of fmt/lint/clippy/typecheck/build and scope
    # tests by structural file diff against their covering superset (`tests_in`), plus mandatory
    # flavor-specific checks. Set BAUKIT_FIXTURE_FULL_TESTS=1 to force full test suites.
    tests_in=""
    tests_mode=full
    case "$flavor" in
        backend) flags=(--backend); backend=true tests_in=combined tests_mode=exact ;;
        web) flags=(--web); web=true tests_in=combined tests_mode=exact ;;
        mobile) flags=(--mobile); name="mobile-fixture"; mobile=true tests_in=combined tests_mode=exact ;;
        mobile-pwa) flags=(--mobile --pwa); mobile=true ;;
        mobile-pwa-auth) flags=(--backend --mobile --pwa --auth oidc); name="mobile-pwa-auth-fixture"; backend=true mobile=true tests_in=auth tests_mode=diff ;;
        mobile-pwa-clerk|mobile-pwa-workos) flags=(--mobile --pwa --auth "${flavor#mobile-pwa-}"); name="$flavor-fixture"; mobile=true ;;
        combined) flags=(--backend --mobile --web); backend=true mobile=true web=true ;;
        mcp) flags=(--backend --mcp --auth oidc); backend=true mcp=true tests_in=auth tests_mode=diff ;;
        auth) flags=(--backend --mobile --web --worker --auth oidc --mcp); name=long-product-name-fixture; backend=true mobile=true web=true mcp=true ;;
        clerk|workos) flags=(--backend --mobile --web --auth "$flavor" --mcp); name="$flavor-provider-fixture"; backend=true mobile=true web=true mcp=true tests_in=auth tests_mode=diff ;;
        platform-standalone) flags=(--backend --platform --web); name=platform-standalone-fixture; backend=true web=true tests_in=combined tests_mode=diff ;;
        platform) flags=(--backend --platform --worker --web --auth oidc); name=platform-fixture; backend=true web=true tests_in=auth tests_mode=web-exact ;;
        *) echo "unknown fixture flavor: $flavor" >&2; exit 2 ;;
    esac
    if [[ "${BAUKIT_FIXTURE_FULL_TESTS:-0}" == 1 ]]; then
        tests_in=""
        tests_mode=full
    fi
    flags+=(--port-offset "$(flavor_port_offset "$flavor")")
    echo "Checking generated fixture: $flavor"
    fresh_fixture_dir "$fixture_parent/$flavor"
    cli/target/debug/baukit new "$name" "${flags[@]}" --dir "$fixture_parent/$flavor" --baukit-path rust
    fixture="$fixture_parent/$flavor/$name"
    if [[ "$only_image" == 1 ]]; then
        if ! "$backend"; then
            echo "BAUKIT_FIXTURE_ONLY_IMAGE=1 requires a backend flavor, got: $flavor" >&2
            exit 2
        fi
        ensure_shared_postgres
        image_checks
        continue
    fi
    backend_tests_mode=full
    web_tests_mode=full
    mobile_tests_mode=full
    diff_backend_mode=""
    diff_backend_filter=""
    diff_web_mode=""
    diff_web_tests=()
    diff_web_headers=false
    diff_web_e2e=false
    diff_web_screenshots=false
    diff_mobile_mode=""
    diff_mobile_tests=()
    if [[ -n "$tests_in" ]]; then
        covering="$fixture_parent/$flavor-$tests_in"
        fresh_fixture_dir "$covering"
        covering_flags_for "$tests_in"
        cli/target/debug/baukit new "$name" "${covering_flags[@]}" \
            --port-offset "$(flavor_port_offset "$flavor")" --dir "$covering" --baukit-path rust
        if [[ "$tests_mode" == exact ]]; then
            # Prove the skipped suites run in combined: its client trees must match, except the
            # files mobile's own checks below cover.
            for client in backend web mobile; do
                if [[ -d "$fixture/$client" ]]; then
                    diff -r -x privacy-manifest.json -x qa "$fixture/$client" "$covering/$name/$client"
                fi
            done
            backend_tests_mode=skip
            web_tests_mode=skip
            mobile_tests_mode=skip
        elif [[ "$tests_mode" == web-exact ]]; then
            # Prove platform's web tree matches auth's web tree byte-for-byte; backend runs full.
            diff -r "$fixture/web" "$covering/$name/web"
            web_tests_mode=skip
        elif [[ "$tests_mode" == diff ]]; then
            plan_file="$fixture_parent/$flavor/diff-test-plan.sh"
            plan_fixture_diff_tests "$fixture" "$covering/$name" "$name" "$mcp" "$plan_file"
            # shellcheck source=/dev/null
            . "$plan_file"
            backend_tests_mode=$diff_backend_mode
            web_tests_mode=$diff_web_mode
            mobile_tests_mode=$diff_mobile_mode
        fi
    fi
    # The fixture sits inside this checkout; stop mise at its parent so it reads only the fixture's mise.toml.
    mise_ceiling="$fixture_parent/$flavor"
    MISE_CEILING_PATHS="$mise_ceiling" mise trust --quiet "$fixture/mise.toml"
    for step in workflow-lint secret-scan osv python-lint shell-lint; do
        (cd "$fixture" && MISE_CEILING_PATHS="$mise_ceiling" mise exec -- sh scripts/repo-lint.sh "$step")
    done
    # The branches can write tracked files, mobile-pwa-auth adds a page and takes it back, so the
    # format check runs again after them.
    format_client=""
    if "$mobile"; then format_client=mobile; fi
    if "$web"; then format_client=web; fi
    if [[ -n "$format_client" ]]; then
        install_fixture_node_modules "$fixture/$format_client"
        check_fixture_format "$fixture" "$format_client"
    fi
    split_fixture_workers
    if "$backend" && [[ "$backend_tests_mode" != skip ]]; then
        ensure_pinned_nextest
    fi
    if "$backend" && [[ "$backend_tests_mode" != skip || ( "$flavor" == auth && "$skip_image" != 1 ) ]]; then
        ensure_shared_postgres
    fi
    if "$backend"; then scripts/install-deploy-tools.sh --only pyyaml; fi
    if [[ "$flavor" == platform* ]]; then check_openapi_client; fi
    if "$backend"; then start_fixture_branch backend backend_checks "$fixture_parent/$flavor"; fi
    if "$web"; then start_fixture_branch web web_checks "$fixture_parent/$flavor"; fi
    if "$mobile"; then start_fixture_branch mobile mobile_checks "$fixture_parent/$flavor"; fi
    if [[ "$flavor" == auth && "$skip_image" != 1 ]]; then
        start_fixture_branch image image_checks "$fixture_parent/$flavor"
    fi
    wait_fixture_branches
    if [[ -n "$format_client" ]]; then
        check_fixture_format "$fixture" "$format_client"
        git -C "$fixture" init --quiet
        git -C "$fixture" add --all
        corepack pnpm --dir "$fixture/$format_client" exec baukit-lint-audit
        rm -rf "$fixture/.git"
    fi
    if [[ "$flavor" == auth ]]; then
        shared_stack_info="$fixture_parent/$flavor/shared-stack.json"
        node scripts/web-code-page/add.mjs "$fixture/web"
        corepack pnpm --dir "$fixture/web" build
        python3 scripts/web-session-stack.py "$fixture" --keep-stack-info "$shared_stack_info"
        python3 scripts/mcp-remote-smoke.py "$fixture" --reuse-stack "$shared_stack_info"
        teardown_shared_stack
    elif [[ "$flavor" == clerk || "$flavor" == workos ]]; then
        python3 scripts/web-session-stack.py "$fixture"
    fi
done
report_flavor
if [[ -n "$counts_file" ]]; then
    if ((flavors_run == 0)) && [[ -n "${BAUKIT_FIXTURE_QUEUE:-}" ]]; then
        echo "empty the other fixture lanes took every flavor" >>"$counts_file"
    else
        echo "checked $flavors_run fixture flavors" >>"$counts_file"
    fi
fi
