#!/usr/bin/env bash
# Sourced by the fixture gates. Generated backends keep their own target dir for final binaries
# (`api` and `migrate` exist in every backend), and share one cargo build dir under
# .generated-fixture/target that persists between runs, so dependencies compile once.
# A new toolchain or rust/Cargo.lock clears it before it grows stale.

fixture_repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
fixture_build_dir="$fixture_repo_root/.generated-fixture/target"

fixture_build_stamp() {
    { rustc -vV; sha256sum "$fixture_repo_root/rust/Cargo.lock"; } | sha256sum | cut -d' ' -f1
}

prepare_fixture_build_dir() {
    local stamp
    stamp=$(fixture_build_stamp)
    mkdir -p "$fixture_build_dir"
    (
        flock 9
        if [[ "$(cat "$fixture_build_dir/.stamp" 2>/dev/null)" != "$stamp" ]]; then
            echo "Clearing $fixture_build_dir: toolchain or rust/Cargo.lock changed"
            find "$fixture_build_dir" -mindepth 1 -maxdepth 1 ! -name .lock -exec rm -rf {} +
            echo "$stamp" >"$fixture_build_dir/.stamp"
        fi
    ) 9>"$fixture_build_dir/.lock"
}

fixture_cargo() {
    CARGO_BUILD_BUILD_DIR="$fixture_build_dir" cargo "$@"
}

# Clears and recreates a generated fixture dir that one flavor or lane owns.
fresh_fixture_dir() {
    rm -rf "${1:?}"
    mkdir -p "$1"
}
