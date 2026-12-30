#!/bin/sh
set -eu

repository_root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$repository_root"

usage() {
  echo "usage: scripts/ci-gate.sh [--affected BASE | --tier full|release] [--only STEP[,STEP...]] [--plan [--json]] [--no-cache] [--no-compiler-cache] | --list-steps | --step NAME" >&2
  exit 2
}

gate_mode=${BAUKIT_GATE_MODE:-full}
workers=${BAUKIT_GATE_WORKERS:-2}
msrv=1.95
gate_log_dir=${BAUKIT_GATE_LOG_DIR:-.ci-gate}
case $gate_log_dir in
  /*) ;;
  *) gate_log_dir=$repository_root/$gate_log_dir ;;
esac
assertion_output=$gate_log_dir/assertions
generated_flavors="backend web mobile mobile-pwa mobile-pwa-auth mobile-pwa-clerk mobile-pwa-workos combined mcp auth clerk workos"

list_steps() {
  cat <<'STEPS'
version-coherence fast - always -
docs-links fast - always -
test-inventory fast - always -
example-lockfiles fast - always -
rust-fmt fast - always -
cli-fmt fast - always -
cargo-deny fast - always -
workflow-lint fast - always -
secret-scan fast - always -
osv fast - always -
python-lint fast - always -
shell-lint fast - always -
metric-names fast - always -
observability-tests fast - always -
observability-rules fast - always -
platform-validate platform-validate - always -
kyverno-policies kyverno - selected -
policy-smt kyverno - selected -
runbook-queries runbooks - selected -
platform-images images - selected -
openapi-breaking fast - selected -
media-grants fast - always -
scripts-tests fast ts-install always -
scripts-slow-tests scripts-slow - always -
rust-clippy rust - always -
rust-tests rust - selected -
rust-check rust - selected -
suite-features rust - selected -
rust-msrv rust - selected -
examples-test rust - selected -
fixture-cli cli - selected fixtures
cli-clippy cli - always -
cli-tests cli - selected -
cli-policy-tests cli - selected -
cli-check cli - selected -
baukit-check cli - always -
template-duplicates cli ts-install,fixture-cli selected -
ts-install ts - always -
fixture-ts-packages ts ts-install selected fixtures,native-android,apk-bundle
ts-unused ts ts-install selected -
ts-duplicates ts ts-install selected -
ts-check ts ts-install selected -
package-dependencies ts ts-check selected -
ts-browser ts ts-check selected -
keycloak-browser keycloak-browser ts-check,fixture-cli selected fixtures
fixture-1 fixtures-1 fixture-ts-packages,fixture-cli selected fixtures
fixture-2 fixtures-2 fixture-ts-packages,fixture-cli selected fixtures
fixture-3 fixtures-3 fixture-ts-packages,fixture-cli selected fixtures
affected-fixture fixtures-2 fixture-cli selected fixtures
native-android android fixture-ts-packages selected -
expo-device android ts-check selected -
apk-bundle apk-bundle fixture-ts-packages selected -
fuzz fuzz - selected -
workflows fast - always -
models models - selected -
models-inductive models - selected -
model-traces model-traces fixture-cli selected -
kani kani - selected -
verus verus - selected -
verus-equivalence verus-equivalence - selected verus
proof-mutants proof-mutants - selected -
mutants mutants - selected -
ts-mutants ts-mutants ts-check selected -
migrations migrations - selected -
vectors vectors - selected -
twin-diff vectors ts-check selected -
platform-e2e platform-e2e - selected -
platform-e2e-nodes platform-e2e-nodes - selected -
trace-suite-link trace-suite-link fixture-ts-packages,fixture-cli selected trace-e2e
trace-web trace-web fixture-ts-packages,fixture-cli selected trace-e2e
trace-platform trace-platform fixture-ts-packages,fixture-cli selected trace-e2e
release-diff release-diff - selected -
STEPS
}

# Marks the TypeScript packages as built when the planned step that builds them ran first.
typescript_built() {
  case " ${BAUKIT_GATE_STEPS:-} " in
    *" $1 "*) export BAUKIT_TYPESCRIPT_BUILT=1 ;;
  esac
}

# Marks the baukit CLI as built when the planned step that builds it ran first.
cli_built() {
  case " ${BAUKIT_GATE_STEPS:-} " in
    *" $1 "*) export BAUKIT_CLI_BUILT=1 ;;
  esac
}

# Every step reports what it checked through `count`, or runs a script under `counted` that reports
# it. A step with no report, or one that checked nothing, fails in gate_counts.py finish. The file's
# path stays out of the steps' environment, so a gate script that a test runs cannot write to it.
count() {
  PYTHONPATH="$repository_root/templates/common/scripts${PYTHONPATH:+:$PYTHONPATH}" BAUKIT_GATE_COUNTS=$counts_file \
    python3 "$repository_root/templates/common/__strict__/scripts/gate_counts.py" "$@"
}
counted() { BAUKIT_GATE_COUNTS=$counts_file "$@"; }
use_pyyaml() {
  scripts/install-deploy-tools.sh --only pyyaml
  # shellcheck source=deploy/lib/tools.sh
  . deploy/lib/tools.sh
  baukit_use_tools "$repository_root" pyyaml
}
run_counted_step() {
  counts_file=$gate_log_dir/counts/$1
  mkdir -p "$gate_log_dir/counts"
  rm -f "$counts_file" "$counts_file.json"
  case $1 in
    native-android | expo-device | apk-bundle) ;;
    *) unset DISPLAY WAYLAND_DISPLAY ;;
  esac
  "step_$(printf %s "$1" | tr - _)"
  count finish "$1" scripts/ci-gate.toml
}

step_version_coherence() { counted scripts/check-version-coherence.py; }
step_docs_links() { counted python3 scripts/check_docs_links.py; }
step_test_inventory() {
  counted env PYTHONPATH=templates/common/scripts python3 templates/common/__strict__/scripts/test-inventory.py \
    --config scripts/test-inventory.toml
}
step_example_lockfiles() { counted python3 scripts/check-example-lockfiles.py; }
step_rust_fmt() {
  cargo fmt --manifest-path rust/Cargo.toml --all --check
  count cargo-targets rust/Cargo.toml
}
step_cli_fmt() {
  cargo fmt --manifest-path cli/Cargo.toml --all --check
  count cargo-targets cli/Cargo.toml
}
step_cargo_deny() {
  cargo deny --manifest-path rust/Cargo.toml --config rust/deny.toml check
  cargo deny --manifest-path rust/fuzz/Cargo.toml --config rust/deny.toml check
  cargo deny --manifest-path cli/Cargo.toml --config cli/deny.toml check
  count checked 3 workspaces
}
step_workflow_lint() {
  actionlint
  zizmor --offline --persona regular --config zizmor.yml .github/workflows
  count files workflows '.github/workflows/*.yml'
}
step_secret_scan() {
  gitleaks git --no-banner --redact --config .gitleaks.toml --log-opts=HEAD .
  count checked "$(git rev-list --count HEAD)" commits
}
step_osv() {
  resolved=$(mktemp -d)
  trap 'rm -rf "$resolved"' EXIT
  set -- -L typescript/pnpm-lock.yaml -L typescript/tools/mutation/pnpm-lock.yaml -L pnpm-lock.yaml \
    -L templates/common/.github/corepack/package-lock.json
  for manifest in rust/Cargo.toml cli/Cargo.toml examples/*/Cargo.toml; do
    directory="$resolved/$(dirname "$manifest")"
    python3 scripts/osv-resolved-lock.py "$manifest" "$directory"
    set -- "$@" -L "$directory/Cargo.lock"
  done
  for lockfile in examples/*/pnpm-lock.yaml; do
    set -- "$@" -L "$lockfile"
  done
  osv-scanner scan source --config osv-scanner.toml "$@"
  count checked $(($# / 2)) lockfiles
}
repository_files() {
  git ls-files -z --cached --others --exclude-standard -- "$@" \
    | python3 -c '
import os, sys
for name in sys.stdin.buffer.read().split(b"\0"):
    if os.path.isfile(name):
        sys.stdout.buffer.write(name + b"\0")
'
}
# templates/ hold Jinja sources that generated products lint after rendering. Their Python
# carries no Jinja, so python-lint also checks it with the products' ruff config.
repository_sources() {
  repository_files "$@" | grep -zvE '(^|/)(node_modules|target|vendor)/|^templates/'
}
step_python_lint() {
  repository_sources '*.py' | xargs -0 ruff check --force-exclude
  repository_sources '*.py' | xargs -0 ruff format --check --force-exclude
  repository_files 'templates/*.py' | xargs -0 ruff check --config templates/common/ruff.toml
  repository_files 'templates/*.py' | xargs -0 ruff format --check --config templates/common/ruff.toml
  repository_sources '*.py' | tr '\0' '\n' | count lines Python files
  count files "Python template files" 'templates/*.py'
}
step_shell_lint() {
  repository_sources '*.sh' | xargs -0 shellcheck
  repository_sources '*.sh' | tr '\0' '\n' | count lines shell scripts
}
step_metric_names() {
  counted python3 deploy/observability/lint/check-metric-names.py --runbooks docs/runbooks/app
  counted python3 deploy/observability/lint/check-metric-names.py --observability-root deploy/observability-platform \
    --allowlist deploy/observability-platform/metrics.txt --no-catalog \
    --runbooks docs/runbooks/platform --require-used
  python3 deploy/observability/lint/check-dashboards.py deploy/observability/dashboards \
    deploy/observability-platform/dashboards
}
step_observability_tests() {
  scripts/install-deploy-tools.sh --only promtool,pint,helm
  use_pyyaml
  count discover deploy/observability/lint 'test_*.py'
}
step_observability_rules() {
  scripts/install-deploy-tools.sh --only promtool,pint
  counted deploy/observability/lint/check-rules.sh deploy/observability deploy/observability-platform
}
step_platform_validate() {
  scripts/install-deploy-tools.sh --only kustomize,kubeconform,helm,flux,kyverno,chainsaw,k3d,kubectl,tla2tools,pyyaml
  counted ./deploy/platform/validate.sh
}
step_kyverno_policies() {
  scripts/install-deploy-tools.sh --only flux,helm,kubeconform,kustomize,kyverno,pyyaml
  counted sh scripts/kyverno-policies.sh all
}
step_policy_smt() {
  scripts/install-deploy-tools.sh --only helm,z3
  # shellcheck source=deploy/lib/tools.sh
  . deploy/lib/tools.sh
  baukit_use_tools "$repository_root" helm z3
  count discover deploy/platform/lint/policy-smt 'test_*.py'
  python3 deploy/platform/lint/policy-smt/check.py
  python3 deploy/platform/lint/policy-smt/egress.py
  count checked 2 solver scripts
}
step_runbook_queries() { counted scripts/runbook-queries.sh; }
step_release_diff() { counted scripts/release-diff.sh; }
step_platform_e2e() {
  scripts/install-deploy-tools.sh --only chainsaw,flux,helm,k3d,kubectl,kustomize,tla2tools
  e2e_artifacts=${BAUKIT_E2E_ARTIFACTS:-$repository_root/.ci-gate/platform-e2e}
  case $e2e_artifacts in
    /*) ;;
    *) e2e_artifacts=$repository_root/$e2e_artifacts ;;
  esac
  BAUKIT_E2E_ARTIFACTS="$e2e_artifacts" ./deploy/platform/e2e/run.sh ${BAUKIT_E2E_SHARD:+--shard "$BAUKIT_E2E_SHARD"}
  count junit "$e2e_artifacts/chainsaw-report.xml"
}
step_platform_e2e_nodes() {
  scripts/install-deploy-tools.sh --only chainsaw,flux,helm,k3d,kubectl,kustomize
  ./deploy/platform/e2e/run.sh --three-nodes
  count junit "${BAUKIT_E2E_ARTIFACTS:-.ci-gate/platform-e2e-nodes}/chainsaw-report.xml"
}
step_trace_suite_link() {
  scripts/install-deploy-tools.sh --only tla2tools
  trace_lane suite-link
}
step_trace_web() {
  scripts/install-deploy-tools.sh --only tla2tools
  trace_lane web
}
step_trace_platform() {
  scripts/install-deploy-tools.sh --only tla2tools
  trace_lane platform
}
# Runs one lane of the trace suite, with the packages and the CLI built once before it.
trace_lane() {
  typescript_built fixture-ts-packages
  cli_built fixture-cli
  if [ "${BAUKIT_TYPESCRIPT_BUILT:-0}" != 1 ]; then
    corepack pnpm --dir typescript install --frozen-lockfile
    scripts/build-fixture-ts-packages.sh
  fi
  if [ "${BAUKIT_CLI_BUILT:-0}" != 1 ]; then
    cargo build --manifest-path cli/Cargo.toml --bin baukit --target-dir cli/target
  fi
  counted env BAUKIT_TYPESCRIPT_BUILT=1 BAUKIT_CLI="$repository_root/cli/target/debug/baukit" \
    python3 scripts/trace_e2e_suite.py --work .generated-fixture/trace-e2e --out .ci-gate/trace-e2e \
    --lane "$1"
}
step_platform_images() {
  scripts/install-deploy-tools.sh --only kustomize,kubeconform,helm,flux,kyverno,trivy,pyyaml
  counted scripts/platform-images.sh
}
step_openapi_breaking() {
  scripts/install-deploy-tools.sh --only oasdiff
  counted sh scripts/openapi-breaking.sh
}
step_media_grants() {
  node_report=$gate_log_dir/counts/media-grants.xml
  NODE_OPTIONS="--test-reporter=spec --test-reporter-destination=stdout --test-reporter=junit --test-reporter-destination=\"$node_report\"" make media-grants-test
  make media-grants-njs-test
  count junit "$node_report"
}
step_scripts_tests() {
  use_pyyaml
  python3 scripts/list-proofs.py --check
  jar=$(tla2tools_jar)
  counted env TLA2TOOLS_JAR="$jar" python3 scripts/unittest_runner.py --start scripts --exclude 'test_slow_*.py'
}
step_scripts_slow_tests() {
  counted python3 scripts/unittest_runner.py --start scripts --pattern 'test_slow_*.py' \
    --tools-dir "${BAUKIT_TOOLS_DIR:-$repository_root/.tools}"
}

step_rust_clippy() {
  cargo clippy --manifest-path rust/Cargo.toml --all-targets -- -D warnings
  cargo clippy --manifest-path rust/Cargo.toml --all-targets --all-features -- -D warnings
  count cargo-targets rust/Cargo.toml
}

step_rust_tests() {
  set --
  if [ "$gate_mode" = affected ]; then
    for package in ${BAUKIT_GATE_RUST_PACKAGES:-all}; do
      [ "$package" = all ] || set -- "$@" --package "$package"
    done
  fi
  [ "$#" -gt 0 ] || set -- --workspace
  rm -rf "$assertion_output"
  mkdir -p "$assertion_output"
  counted env BAUKIT_ASSERT_OUTPUT="$assertion_output" BAUKIT_GATE_WORKERS="$workers" scripts/rust-tests.sh "$@"
  [ "$1" != --workspace ] || set --
  counted python3 scripts/assertion-coverage.py "$assertion_output" "$@"
}

step_rust_check() {
  RUSTDOCFLAGS="-D warnings" cargo doc --manifest-path rust/Cargo.toml --workspace --all-features --no-deps
  cargo package --manifest-path rust/Cargo.toml --workspace --locked --no-verify --allow-dirty
  count cargo-targets rust/Cargo.toml
}
step_suite_features() { counted ./scripts/check-suite-features.sh; }
step_rust_msrv() {
  cargo "+$msrv" check --manifest-path rust/Cargo.toml --target-dir rust/target/msrv --workspace --all-targets
  count cargo-targets rust/Cargo.toml
}
step_fuzz() {
  cargo fmt --manifest-path rust/fuzz/Cargo.toml --all --check
  cargo clippy --manifest-path rust/fuzz/Cargo.toml --all-targets -- -D warnings
  if [ "${BAUKIT_FUZZ_MODE:-}" = corpus ]; then
    counted env BAUKIT_GATE_WORKERS="$workers" sh scripts/fuzz.sh --corpus-only all
  else
    counted env BAUKIT_GATE_WORKERS="$workers" sh scripts/fuzz.sh all ${BAUKIT_FUZZ_SECONDS:+"$BAUKIT_FUZZ_SECONDS"}
  fi
}

# kani-full, proof-mutants-full, mutants-full, ts-mutants-full, fuzz-nightly, contract-fuzz, cli-image-matrix, skill-evals, skill-tasks, ui-explore and sim-long are not in --list-steps: the nightly workflow calls them with
# --step, and the full gate would otherwise spend hours on them.
# The kani and proof-mutants lanes share ~/.kani. `cargo kani setup` reinstalls even when Kani is
# present, so two lanes overwrite each other's bundle. Any other cargo kani call installs only when
# it is missing or half-installed; the lock keeps two of those apart.
kani_setup() {
  lock="${XDG_CACHE_HOME:-$HOME/.cache}/baukit/kani-setup.lock"
  mkdir -p "$(dirname "$lock")"
  flock "$lock" cargo kani --version
}
step_kani() {
  python3 scripts/list-proofs.py --check
  if [ "$gate_mode" = affected ] && [ "${BAUKIT_GATE_RUST_PACKAGES:-all}" != all ]; then
    pkg_file=$(mktemp)
    printf '%s\n' "$BAUKIT_GATE_RUST_PACKAGES" | tr ' \t' '\n' >"$pkg_file"
    set --
    while IFS= read -r pkg; do
      [ -n "$pkg" ] && set -- "$@" "$pkg"
    done <"$pkg_file"
    rm -f "$pkg_file"
    counted env BAUKIT_GATE_WORKERS="$workers" python3 scripts/proof_kani.py --packages "$@"
  else
    counted env BAUKIT_GATE_WORKERS="$workers" python3 scripts/proof_kani.py
  fi
}
step_kani_full() {
  python3 scripts/list-proofs.py --check
  counted env BAUKIT_GATE_WORKERS="$workers" python3 scripts/proof_kani.py
}
step_verus() {
  if [ ! -d rust/verus ]; then
    echo "verus: rust/verus does not exist yet"
    count checked 0 Verus proofs
    return 0
  fi
  counted python3 scripts/list-proofs.py --check
  cargo verus verify --manifest-path rust/verus/Cargo.toml
  cargo clippy --locked --manifest-path rust/verus/Cargo.toml --all-targets -- -D warnings
  cargo clippy --locked --manifest-path rust/verus/equivalence/Cargo.toml --all-targets -- -D warnings
  cargo test --locked --manifest-path rust/verus/equivalence/Cargo.toml
  count cargo-tests rust/verus/equivalence/Cargo.toml --locked
}
step_verus_equivalence() {
  if [ ! -d rust/verus/equivalence ]; then
    echo "verus-equivalence: rust/verus/equivalence does not exist yet"
    count checked 0 Kani harnesses
    return 0
  fi
  python3 scripts/list-proofs.py --check
  counted env BAUKIT_GATE_WORKERS="$workers" python3 scripts/proof_kani.py --verus-equivalence
}
# Kills the declared mutants of every proof the branch touches since BAUKIT_GATE_BASE, or else since
# the merge base with origin/main, the base a pull request compares with. proof-mutants-full, which
# takes too long for the gate, runs nightly.
step_proof_mutants() {
  base=${BAUKIT_GATE_BASE:-$(git merge-base HEAD origin/main 2>/dev/null || true)}
  if [ -z "$base" ]; then
    echo "proof-mutants: no merge base with origin/main; set BAUKIT_GATE_BASE" >&2
    return 2
  fi
  run_proof_mutants --changed-since "$base"
}
step_proof_mutants_full() {
  if [ -n "${BAUKIT_PROOF_MUTANTS_SHARD:-}" ]; then
    run_proof_mutants --shard "$BAUKIT_PROOF_MUTANTS_SHARD"
  else
    run_proof_mutants
  fi
}
run_proof_mutants() {
  kani_setup
  jar=$(tla2tools_jar)
  scripts/install-deploy-tools.sh --only helm,z3
  # shellcheck source=deploy/lib/tools.sh
  . deploy/lib/tools.sh
  baukit_use_tools "$repository_root" helm z3
  counted env TLA2TOOLS_JAR="$jar" python3 scripts/proof-mutants.py "$@"
}
no_browsers=/nonexistent
# Mutate the lines changed since BAUKIT_GATE_BASE, or else the merge base with origin/main, when the
# estimate from the last full run fits `later` of [quality.mutants_budget_seconds]; otherwise defer to
# the nightly full run.
step_mutants() {
  set -- rust-diff
  [ -n "${BAUKIT_GATE_BASE:-}" ] && set -- "$@" --base "$BAUKIT_GATE_BASE"
  [ -n "${BAUKIT_MUTANTS_BUDGET:-}" ] && set -- "$@" --budget "$BAUKIT_MUTANTS_BUDGET"
  [ "${BAUKIT_MUTANTS_NO_DEFER:-0}" = 1 ] && set -- "$@" --no-defer
  counted python3 scripts/mutants.py "$@"
}
step_ts_mutants() {
  set -- ts-diff
  [ -n "${BAUKIT_GATE_BASE:-}" ] && set -- "$@" --base "$BAUKIT_GATE_BASE"
  [ -n "${BAUKIT_MUTANTS_BUDGET:-}" ] && set -- "$@" --budget "$BAUKIT_MUTANTS_BUDGET"
  [ "${BAUKIT_MUTANTS_NO_DEFER:-0}" = 1 ] && set -- "$@" --no-defer
  counted env PLAYWRIGHT_BROWSERS_PATH="$no_browsers" python3 scripts/mutants.py "$@"
}
# BAUKIT_MUTANTS_NIGHTLY_JOB runs the shard that today's date gives this job of the nightly matrix, and
# BAUKIT_MUTANTS_SHARD one shard by number. With neither, every mutant runs.
step_mutants_full() {
  set -- rust-full
  [ -n "${BAUKIT_MUTANTS_NIGHTLY_JOB:-}" ] && set -- "$@" --nightly-job "$BAUKIT_MUTANTS_NIGHTLY_JOB"
  [ -n "${BAUKIT_MUTANTS_SHARD:-}" ] && set -- "$@" --shard "$BAUKIT_MUTANTS_SHARD"
  [ "${BAUKIT_MUTANTS_BLOCKING_ONLY:-0}" = 1 ] && set -- "$@" --blocking-only
  counted python3 scripts/mutants.py "$@"
}
step_ts_mutants_full() {
  set -- ts-full
  [ -n "${BAUKIT_TS_MUTANTS_SHARD:-}" ] && set -- "$@" --shard "$BAUKIT_TS_MUTANTS_SHARD"
  [ "${BAUKIT_TS_MUTANTS_FORCE:-0}" = 1 ] && set -- "$@" --force
  counted env PLAYWRIGHT_BROWSERS_PATH="$no_browsers" python3 scripts/mutants.py "$@"
}
# Prints TLA2TOOLS_JAR, or installs the deploy/tools.toml pin and prints its path.
tla2tools_jar() {
  if [ -n "${TLA2TOOLS_JAR:-}" ]; then
    printf '%s\n' "$TLA2TOOLS_JAR"
    return
  fi
  scripts/install-deploy-tools.sh --only tla2tools >&2
  printf '%s\n' "${BAUKIT_TOOLS_DIR:-$repository_root/.tools}/bin/tla2tools"
}
step_models() {
  jar=$(tla2tools_jar)
  counted env TLC_WORKERS="${TLC_WORKERS:-4}" \
    TLA2TOOLS_JAR="$jar" sh models/check.sh
}
step_models_inductive() {
  scripts/install-deploy-tools.sh --only apalache >&2
  counted env APALACHE_JAR="${BAUKIT_TOOLS_DIR:-$repository_root/.tools}/bin/apalache" sh models/apalache.sh
}
# Paired tests (crate:test, crate:test/filter, or crate:lib/filter for unit tests, plus the
# TypeScript C-02 test and the sync conformance cases) write traces under BAUKIT_TRACE_DIR/<Model>/.
# models/trace-check.sh checks them against models/<Model>, then checks the golden traces, with up
# to 4 TLC worker JVMs capped at -Xmx1g each.
trace_tests="baukit-jobs:integration/postgres_state_machine:: baukit-jobs:postgres_trace_atomic baukit-jobs:postgres_trace_two_workers baukit-sync:pull_trace baukit-sync:pull_trace_order baukit-suite:membership_trace baukit-suite:membership_hub_trace baukit-auth:lib/trace_tests baukit-suite:integration/protocol::link_trace baukit-suite:link_trace baukit-suite:inbox_trace baukit-erasure:saga_trace baukit-erasure:saga_production_trace baukit-erasure:saga_model baukit-sync:sync_model baukit-sync:trace_lost_events baukit-trace:integration/trace_lost_output baukit-suite:lib/imp::tests baukit-sim:integration/job_lease::job_lease_holds_on_every_seed baukit-sim:integration/erasure_saga::erasure_saga_holds_on_every_seed baukit-sim:integration/key_rotation::key_rotation_holds_on_every_seed baukit-suite:inbox_model baukit-auth:lib/session_family_model baukit-auth:integration/grant_revoke_trace baukit-auth:integration/pending_action_trace baukit-push:send_once_trace baukit-suite:entitlement_reconcile_trace baukit-suite:credit_spend_trace baukit-test:lease_trace baukit-test:trace_events_table baukit-integrations:token_renewal/trace baukit-audit:lib/trace_tests baukit-data-subject:integration/server::operation_trace baukit-suite:integration/protocol::delivery_probe::delivery_trace baukit-suite:integration/member_copy::trace"
# One nextest call builds the paired test targets once into their own target dir and runs the
# paired tests in parallel; `crate:test/filter` and `crate:lib/filter` pairs narrow it with a
# filterset. The tests mostly wait on their PostgreSQL containers, so the thread count does not
# follow the core grant.
trace_test_threads=8
step_model_traces() {
  jar=$(tla2tools_jar)
  traces=$(mktemp -d)
  trap 'rm -rf "$traces"' EXIT
  features=
  filter=
  lib_selected=
  set --
  for pair in $trace_tests; do
    crate=${pair%%:*}
    target=${pair#*:}
    case ",$features," in
      *",$crate/trace-validation,"*) ;;
      *)
        features="$features${features:+,}$crate/trace-validation"
        set -- "$@" -p "$crate"
        ;;
    esac
    case $target in
      lib/*)
        [ -n "$lib_selected" ] || set -- "$@" --lib
        lib_selected=1
        selected="package($crate) & kind(lib) & test(${target#lib/})"
        ;;
      */*)
        set -- "$@" --test "${target%%/*}"
        selected="binary_id($crate::${target%%/*}) & test(${target#*/})"
        ;;
      *)
        set -- "$@" --test "$target"
        selected="binary_id($crate::$target)"
        ;;
    esac
    filter="$filter${filter:+ | }($selected)"
  done
  BAUKIT_TRACE_DIR=$traces cargo nextest run --manifest-path rust/Cargo.toml \
    --target-dir rust/target/model-traces --features "$features" "$@" \
    --run-ignored all --no-fail-fast --test-threads "$trace_test_threads" -E "$filter" --profile model-traces
  count junit rust/target/nextest/model-traces/junit.xml
  # C-02 in data-contracts and the account switch tests in auth-native and api-runtime write
  # ClientAccountSwitch traces, the conformance kit in sync-client writes ClientSync traces, its
  # request queue test writes RequestQueue traces, and the idempotency test in api-runtime writes
  # IdempotencyLifecycle traces, all through @baukit/trace-validation. They run against the built packages.
  corepack pnpm --dir typescript install --frozen-lockfile
  (cd typescript && corepack pnpm exec turbo run build --concurrency=2 \
    --filter '@baukit/data-contracts^...' --filter '@baukit/auth-native^...' \
    --filter '@baukit/api-runtime^...' \
    --filter @baukit/sync-client)
  BAUKIT_TRACE_DIR=$traces corepack pnpm --dir typescript --filter @baukit/data-contracts exec \
    vitest run --config ../../vitest.config.ts src/scoped-lifecycle.property.test.ts \
    src/partition-owner-trace.property.test.ts src/revisioned-writes-trace.property.test.ts
  BAUKIT_TRACE_DIR=$traces corepack pnpm --dir typescript --filter @baukit/sync-client exec \
    vitest run --config ../../vitest.config.ts src/conformance.test.ts \
    src/requests-trace.property.test.ts
  BAUKIT_TRACE_DIR=$traces corepack pnpm --dir typescript --filter @baukit/auth-native exec \
    vitest run --config ../../vitest.config.ts src/account-switch.property.test.ts
  BAUKIT_TRACE_DIR=$traces corepack pnpm --dir typescript --filter @baukit/api-runtime exec \
    vitest run --config ../../vitest.config.ts src/account-switch.property.test.ts \
    src/idempotency-trace.property.test.ts
  cli_built fixture-cli
  [ -n "${BAUKIT_CLI_BUILT:-}" ] || cargo build --manifest-path cli/Cargo.toml --bin baukit --target-dir cli/target
  counted cli/target/debug/baukit models coverage "$traces"
  trace_check_jobs=${BAUKIT_GATE_WORKERS:-$(getconf _NPROCESSORS_ONLN)}
  [ "$trace_check_jobs" -le 4 ] || trace_check_jobs=4
  counted env TLA2TOOLS_JAR="$jar" TRACE_CHECK_JOBS="$trace_check_jobs" sh models/trace-check.sh "$traces"/*
  counted env TLA2TOOLS_JAR="$jar" TRACE_CHECK_JOBS="$trace_check_jobs" sh models/trace-check.sh
}
step_migrations() {
  counted python3 scripts/check-migrations.py lint
  counted python3 scripts/check-migrations.py double-apply
  counted sh scripts/migrations-old-binary.sh
}
step_workflows() {
  use_pyyaml
  actionlint
  zizmor --offline --persona auditor --min-severity low --config zizmor.yml .github/workflows
  counted python3 scripts/check-release-shape.py .github/workflows
}
step_vectors() { counted python3 scripts/regenerate-vectors.py --check; }
step_vectors_regenerate() { counted python3 scripts/regenerate-vectors.py; }
step_twin_diff() {
  typescript_built ts-check
  if [ "${BAUKIT_TYPESCRIPT_BUILT:-0}" != 1 ]; then
    corepack pnpm --dir typescript install --frozen-lockfile
    corepack pnpm --dir typescript exec turbo run build --filter @baukit/sync-client --filter @baukit/api-runtime
  fi
  counted cargo run --locked --manifest-path rust/Cargo.toml --target-dir rust/target/vectors -p baukit-twin-diff
}
step_sim_long() {
  BAUKIT_SIM_SEEDS="${BAUKIT_SIM_SEEDS:-100000}" cargo test --locked --release --manifest-path rust/Cargo.toml \
    --target-dir rust/target/sim-long -p baukit-sim --test integration
  count cargo-tests rust/Cargo.toml --locked --release --target-dir rust/target/sim-long -p baukit-sim \
    --test integration
}
step_fuzz_nightly() {
  cargo fmt --manifest-path rust/fuzz/Cargo.toml --all --check
  counted sh scripts/fuzz.sh "${BAUKIT_FUZZ_TARGET:-all}" "${BAUKIT_FUZZ_SECONDS:-900}"
}

step_contract_fuzz() {
  sh scripts/schemathesis-nightly.sh
  count uncounted "Schemathesis picks its examples per operation and writes them to its own report"
}
step_ui_explore() { counted bash scripts/ui-explore-nightly.sh; }
step_skill_evals() {
  cargo build --manifest-path cli/Cargo.toml --bin baukit --target-dir cli/target
  counted python3 scripts/skill_evals.py --baukit cli/target/debug/baukit
}
step_skill_tasks() {
  cargo build --manifest-path cli/Cargo.toml --bin baukit --target-dir cli/target
  counted python3 scripts/skill_tasks.py verify --baukit cli/target/debug/baukit
}

step_examples_test() {
  cargo test --locked --manifest-path examples/minimal-api/Cargo.toml -- --test-threads "$workers"
  count cargo-tests examples/minimal-api/Cargo.toml --locked
}

step_cli_clippy() {
  cargo clippy --manifest-path cli/Cargo.toml --all-targets -- -D warnings
  count cargo-targets cli/Cargo.toml
}
# The fixture lanes run this CLI. It builds once here, before they start, instead of in each lane.
step_fixture_cli() {
  cargo build --manifest-path cli/Cargo.toml --bin baukit --target-dir cli/target
  count uncounted "builds the CLI for the fixture lanes"
}
step_cli_tests() {
  counted env BAUKIT_INSTA_UNREFERENCED=reject sh scripts/cli-tests.sh -E 'not (test(policy_check_) | binary(keys_sops) | binary(platform_render))' --test-threads "$workers"
}
step_cli_image_matrix() {
  BAUKIT_FULL_IMAGE_MATRIX=1 cargo test --manifest-path cli/Cargo.toml --test dockerfile -- --include-ignored buildkit_checks_and_builds_every_binary
  count cargo-tests cli/Cargo.toml --test dockerfile buildkit_checks_and_builds_every_binary
}
step_cli_policy_tests() {
  scripts/install-deploy-tools.sh --only helm,kustomize,kyverno,sops,flux
  cargo test --manifest-path cli/Cargo.toml --test policy_check --test keys_sops --test platform_render -- --include-ignored --test-threads "$workers"
  count cargo-tests cli/Cargo.toml --test policy_check --test keys_sops --test platform_render
}
step_cli_check() {
  RUSTDOCFLAGS="-D warnings" cargo doc --manifest-path cli/Cargo.toml --no-deps
  count cargo-targets cli/Cargo.toml
}
step_baukit_check() {
  ast-grep test -c lint/ast-grep/sgconfig.yml
  cargo run --manifest-path cli/Cargo.toml --bin baukit -- check --root .
  count files "ast-grep rule tests" 'lint/ast-grep/rule-tests/*-test.yml'
}

step_ts_install() {
  corepack pnpm --dir typescript install --frozen-lockfile
  count uncounted "installs the TypeScript dependencies"
}
step_fixture_ts_packages() {
  scripts/build-fixture-ts-packages.sh
  count uncounted "builds the TypeScript packages for the fixture lanes"
}
step_ts_check() {
  report_dir=${BAUKIT_GATE_TEST_REPORT_DIR:-$gate_log_dir/tests/ts-check}
  mkdir -p "$report_dir"
  rm -f "$report_dir/vitest-baukit-typescript-unit.xml"
  corepack pnpm --dir typescript run test:source-maps
  corepack pnpm --dir typescript run build:workspace
  corepack pnpm --dir typescript run lint:workspace
  BAUKIT_GATE_TEST_REPORT_DIR="$report_dir" corepack pnpm --dir typescript run test:workspace
  count junit "$report_dir/vitest-baukit-typescript-unit.xml"
  corepack pnpm --dir typescript run format:check:workspace
  scripts/check-expo-examples.sh
  node typescript/packages/eslint-config/baukit-format.js typescript deploy examples
  node typescript/packages/eslint-config/lint-audit.js typescript deploy examples
}
step_ts_unused() {
  corepack pnpm --dir typescript exec knip --production --no-progress
  count files "TypeScript files" 'typescript/*.ts' 'typescript/*.tsx'
}
step_ts_duplicates() {
  merge_base=$(git merge-base "${BAUKIT_GATE_BASE:-origin/main}" HEAD)
  (cd typescript && counted env PYTHONPATH=../scripts python3 ../templates/common/__strict__/scripts/new-clones.py "$merge_base" node_modules/.bin/jscpd)
}
step_template_duplicates() {
  cli_built fixture-cli
  [ -n "${BAUKIT_CLI_BUILT:-}" ] || cargo build --manifest-path cli/Cargo.toml --bin baukit --target-dir cli/target
  counted env PYTHONPATH=templates/common/scripts python3 scripts/template_duplicates.py \
    cli/target/debug/baukit typescript/node_modules/.bin/jscpd
}
step_package_dependencies() { counted python3 scripts/check-package-dependencies.py; }
step_ts_browser() {
  counted scripts/ts-browser.sh --log-dir "$gate_log_dir"
}

step_keycloak_browser() {
  typescript_built ts-check
  cli_built fixture-cli
  counted scripts/keycloak-browser.sh
}

# The fixture lanes take flavors from one queue per gate run, longest first, so the lanes
# end close together however the flavor times shift.
fixture_queue_order="clerk workos auth platform mobile-pwa-auth platform-standalone combined mcp mobile-pwa-clerk mobile-pwa-workos web mobile-pwa mobile backend"

run_fixture_flavors() {
  typescript_built fixture-ts-packages
  cli_built fixture-cli
  # shellcheck disable=SC2086 # the flavor list is space-separated words, one argument each
  counted env BAUKIT_FIXTURE_BUILD_NAME="${2:-flavors}" ./scripts/generated-fixture-gate.sh $1
}
step_generated_fixture() { run_fixture_flavors "${BAUKIT_FIXTURE_FLAVORS:-$generated_flavors}"; }
step_platform_fixture() { run_fixture_flavors "platform-standalone platform"; }
# Outside a gate run there is no run id, so the lane gets a queue of its own and runs every flavor.
run_fixture_queue() {
  queue_root="$repository_root/.generated-fixture/queue"
  mkdir -p "$queue_root"
  find "$queue_root" -mindepth 1 -maxdepth 1 -mmin +1440 -exec rm -rf {} +
  BAUKIT_FIXTURE_QUEUE="$queue_root/${BAUKIT_GATE_RUN_ID:-$1-$$}"
  export BAUKIT_FIXTURE_QUEUE
  run_fixture_flavors "$fixture_queue_order" "$1"
}
step_fixture_1() { run_fixture_queue fixture-1; }
step_fixture_2() { run_fixture_queue fixture-2; }
step_fixture_3() { run_fixture_queue fixture-3; }
step_affected_fixture() {
  cli_built fixture-cli
  counted ./scripts/affected-fixture-gate.sh
}
step_native_android() {
  typescript_built fixture-ts-packages
  make native-android-gate
  count uncounted "compiles and boots the generated app"
}
step_apk_bundle() {
  typescript_built fixture-ts-packages
  BAUKIT_QA_GRADLE_WORKERS=$workers BAUKIT_QA_NATIVE_JOBS=$workers make apk-bundle-gate
  count uncounted "builds the release APK twice"
}
step_expo_device() {
  typescript_built ts-check
  counted make expo-device-conformance
}

# ~/.cargo/config.toml may name another rustc wrapper (kache). Two wrappers on one target dir
# leave read-only outputs that the next build cannot overwrite, so every step pins the caller's
# RUSTC_WRAPPER, and an unset one means no wrapper.
pin_rustc_wrapper() {
  RUSTC_WRAPPER=${RUSTC_WRAPPER-}
  export RUSTC_WRAPPER
}

step_target_dirs() {
  if [ -n "${CARGO_TARGET_DIR:-}" ]; then
    echo "$CARGO_TARGET_DIR"
    return
  fi
  case "$1" in
    rust-* | suite-features | kani | kani-full) echo rust/target ;;
    model-traces) echo rust/target/model-traces cli/target ;;
    vectors | twin-diff) echo rust/target/vectors ;;
    cli-* | baukit-check | fixture-cli | template-duplicates) echo cli/target ;;
    examples-test) echo examples/minimal-api/target ;;
    fuzz | fuzz-nightly) echo rust/fuzz/target ;;
    proof-mutants | proof-mutants-full)
      if [ "${BAUKIT_PROOF_MUTANTS_USE_WORKSPACE_TARGET:-0}" = 1 ]; then
        echo rust/target
      else
        echo rust/target/proof-mutants/build
      fi
      ;;
    mutants | mutants-full)
      if [ "${BAUKIT_MUTANTS_USE_WORKSPACE_TARGET:-0}" = 1 ]; then
        echo rust/target cli/target
      else
        echo rust/target/mutants cli/target/mutants
      fi
      ;;
    verus) echo rust/verus/target rust/verus/equivalence/target ;;
    verus-equivalence) echo rust/verus/equivalence/target/kani ;;
  esac
}

# kache hardlinks its cache entries into the target dir read-only and replaces them itself.
require_writable_targets() {
  [ "$(basename "${RUSTC_WRAPPER:-none}")" = kache ] && return 0
  for target in $(step_target_dirs "$1"); do
    [ -d "$target" ] || continue
    readonly_file=$(find "$target" ! -perm -u+w -print -quit)
    [ -z "$readonly_file" ] && continue
    echo "gate: $target holds read-only build outputs such as $readonly_file, left by another rustc wrapper." >&2
    echo "gate: run 'rm -rf $target' and rerun the step; deleting only the read-only files breaks the other wrapper's cache." >&2
    return 1
  done
}

uncached_step_note() {
  if [ -z "${BAUKIT_GATE_RUN_ID:-}" ] && [ -z "${CI:-}" ]; then
    echo "gate: --step $1 neither reads nor stores the result cache; scripts/ci-gate.sh --only $1 does" >&2
  fi
}

case "${1:-}" in
  --list-steps)
    list_steps
    ;;
  --step)
    [ "$#" -eq 2 ] || usage
    uncached_step_note "$2"
    pin_rustc_wrapper
    require_writable_targets "$2"
    run_counted_step "$2"
    ;;
  "" | --affected | --tier | --only | --plan | --json | --no-cache | --no-compiler-cache)
    prev_arg=
    for arg in "$@"; do
      if [ "$prev_arg" = --tier ] && [ "$arg" = release ]; then
        unset BAUKIT_FUZZ_MODE
      elif [ "$arg" = --tier=release ]; then
        unset BAUKIT_FUZZ_MODE
      fi
      prev_arg=$arg
    done
    PYTHONPATH="templates/common/scripts${PYTHONPATH:+:$PYTHONPATH}" exec python3 templates/common/__strict__/scripts/gate.py run --name "Baukit gate" \
      --script "sh scripts/ci-gate.sh" --settings scripts/ci-gate.toml \
      --log-dir "${BAUKIT_GATE_LOG_DIR:-.ci-gate}" "$@"
    ;;
  *)
    usage
    ;;
esac
