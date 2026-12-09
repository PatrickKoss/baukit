#!/usr/bin/env bash
set -euo pipefail

export CI=true CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-6} VITEST_MAX_WORKERS=${VITEST_MAX_WORKERS:-4}
repo_root=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo_root"
export BAUKIT_FIXTURE_BUILD_NAME=mcp-remote
# shellcheck source=scripts/fixture-cargo.sh
. scripts/fixture-cargo.sh
fixture_name=long-product-name-fixture
fixture_parent="$repo_root/.generated-fixture/mcp-remote"
fixture="$fixture_parent/$fixture_name"

cargo build --manifest-path cli/Cargo.toml --bin baukit
prepare_fixture_build_dir
if [[ "${BAUKIT_TYPESCRIPT_BUILT:-0}" != 1 ]]; then
    corepack pnpm --dir typescript install --frozen-lockfile
    scripts/build-fixture-ts-packages.sh
fi
fresh_fixture_dir "$fixture_parent"
cli/target/debug/baukit new "$fixture_name" --backend --web --mobile --worker --mcp --auth oidc --dir "$fixture_parent" --baukit-path rust
fixture_cargo fmt --manifest-path "$fixture/backend/Cargo.toml" --all --check
fixture_cargo clippy --manifest-path "$fixture/backend/Cargo.toml" --all-targets -- -D warnings
fixture_cargo test --manifest-path "$fixture/backend/Cargo.toml" -- --include-ignored
fixture_cargo test --manifest-path "$fixture/backend/Cargo.toml" -p "$fixture_name-bin" --test openapi_drift
fixture_cargo test --manifest-path "$fixture/backend/Cargo.toml" -p "$fixture_name-mcp" --test tool_drift
fixture_cargo build --manifest-path "$fixture/backend/Cargo.toml" -p "$fixture_name-bin" --bins
corepack pnpm --dir "$fixture/web" build
corepack pnpm --dir "$fixture/web" lint
corepack pnpm --dir "$fixture/web" run test:coverage
corepack pnpm --dir "$fixture/web" run test:scripts
# Expo API "expected" versions move with upstream releases and the release-age cooldown blocks following them.
EXPO_OFFLINE=1 corepack pnpm --dir "$fixture/mobile" exec expo install --check
corepack pnpm --dir "$fixture/mobile" run typecheck
corepack pnpm --dir "$fixture/mobile" lint
corepack pnpm --dir "$fixture/mobile" run test:coverage
python3 scripts/mcp-remote-smoke.py "$fixture"
