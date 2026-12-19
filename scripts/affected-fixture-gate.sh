#!/usr/bin/env bash
set -euo pipefail

repo_root=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo_root"
export BAUKIT_FIXTURE_BUILD_NAME=affected
# shellcheck source=scripts/fixture-cargo.sh
. scripts/fixture-cargo.sh
fixture_parent="$repo_root/.generated-fixture/affected"
fresh_fixture_dir "$fixture_parent"

if [[ "${BAUKIT_CLI_BUILT:-0}" != 1 ]]; then
    cargo build --manifest-path cli/Cargo.toml --bin baukit --target-dir cli/target
fi
cli/target/debug/baukit new fixture --backend --quality strict --dir "$fixture_parent" --baukit-path rust
fixture="$fixture_parent/fixture"
commit() {
    git -C "$fixture" add -A
    git -C "$fixture" -c user.name=gate -c user.email=gate@example.invalid commit -qm "$1"
}
plan() {
    (cd "$fixture" && BAUKIT_GATE_CORES=12 sh scripts/quality-gate.sh --affected HEAD^ --plan)
}
expect() {
    grep -qF -- "$2" <<<"$1" || { echo "affected fixture: missing \`$2\`" >&2; exit 1; }
}
refuse() {
    if grep -qF -- "$2" <<<"$1"; then echo "affected fixture: unexpected \`$2\`" >&2; exit 1; fi
}

git -C "$fixture" init -q
commit base
echo "// affected" >> "$fixture/backend/crates/fixture-domain/src/lib.rs"
commit crate
crate_plan=$(plan)
echo "$crate_plan"
expect "$crate_plan" "gate: mode affected against HEAD^"
expect "$crate_plan" "gate: rust packages: fixture-"
expect "$crate_plan" "backend/rust-tests (selected by backend)"
expect "$crate_plan" "(fast check)"
expect "$crate_plan" "images/images (fast check)"
expect "$crate_plan" "fuzz/fuzz (selected by fuzz)"
refuse "$crate_plan" "(full gate)"

echo "# affected" >> "$fixture/backend/Cargo.lock"
commit lockfile
lock_plan=$(plan)
echo "$lock_plan"
expect "$lock_plan" "gate: mode full against HEAD^"
expect "$lock_plan" "images (full gate)"
refuse "$lock_plan" "(selected by"

echo "# affected" >> "$fixture/deploy/gitops/testing/kustomization.yaml"
commit deploy
deploy_plan=$(plan)
echo "$deploy_plan"
expect "$deploy_plan" "gate: mode affected against HEAD^"
expect "$deploy_plan" "fast/deploy-values (selected by deploy-values)"
expect "$deploy_plan" "backend/deploy-config (selected by deploy-config)"
refuse "$deploy_plan" "rust-tests"
refuse "$deploy_plan" "(full gate)"
[[ -z "${BAUKIT_GATE_COUNTS:-}" ]] || echo "checked 3 gate plans" >>"$BAUKIT_GATE_COUNTS"
