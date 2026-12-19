#!/usr/bin/env bash
# Sourced by the fixture gates. Generated backends keep their own target dir for final binaries
# (`api` and `migrate` exist in every backend). Each gate lane shares one cargo build dir,
# .generated-fixture/target/$BAUKIT_FIXTURE_BUILD_NAME, that persists between runs, so
# dependencies compile once. Cargo locks a build dir for the whole build, so lanes that run in
# parallel need different names. A new toolchain or rust/Cargo.lock clears it.

fixture_repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
fixture_build_dir="$fixture_repo_root/.generated-fixture/target/${BAUKIT_FIXTURE_BUILD_NAME:-flavors}"

# Match gate_compiler.py: prefer sccache when installed and RUSTC_WRAPPER is unset,
# and pin to empty otherwise so a kache entry in ~/.cargo/config.toml never leaks in.
if [[ -z "${RUSTC_WRAPPER+x}" ]]; then
    RUSTC_WRAPPER=$(command -v sccache || true)
fi
export RUSTC_WRAPPER
if [[ "$(basename -- "${RUSTC_WRAPPER:-none}")" == "sccache" ]]; then
    export CARGO_INCREMENTAL=0
    if [[ -z "${SCCACHE_BASEDIRS+x}" ]]; then
        SCCACHE_BASEDIRS=$fixture_repo_root
        export SCCACHE_BASEDIRS
    fi
fi

fixture_build_stamp() {
    {
        rustc -vV
        sha256sum "$fixture_repo_root/rust/Cargo.lock"
        printf 'wrapper=%s\n' "$(basename -- "${RUSTC_WRAPPER:-none}")"
    } | sha256sum | cut -d' ' -f1
}

prepare_fixture_build_dir() {
    local stamp
    stamp=$(fixture_build_stamp)
    mkdir -p "$fixture_build_dir"
    (
        flock 9
        if [[ "$(cat "$fixture_build_dir/.stamp" 2>/dev/null)" != "$stamp" ]]; then
            echo "Clearing $fixture_build_dir: toolchain, wrapper, or rust/Cargo.lock changed"
            find "$fixture_build_dir" -mindepth 1 -type d ! -perm -u+wx -exec chmod u+wx {} \;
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

# With BAUKIT_FIXTURE_QUEUE set, lanes share the flavors: bash's noclobber creates the claim file
# with O_EXCL, so exactly one lane claims each flavor. Without it every flavor is this lane's.
# mkdir(1) is not exclusive everywhere: uutils coreutils before 0.11, the default on Ubuntu 26.04,
# reports success when a racing mkdir created the directory first
# (https://github.com/uutils/coreutils/commit/bf423f388d543b9180db6b7283d82b301f138913).
claim_fixture_flavor() {
    [[ -z "${BAUKIT_FIXTURE_QUEUE:-}" ]] && return 0
    mkdir -p "$BAUKIT_FIXTURE_QUEUE"
    (set -o noclobber && : >"$BAUKIT_FIXTURE_QUEUE/$1") 2>/dev/null
}
