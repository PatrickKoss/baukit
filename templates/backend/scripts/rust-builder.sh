#!/bin/sh
# Runs cargo with the Rust version that mise.toml pins, also in a shell without mise.
# Usage: scripts/rust-builder.sh CARGO_ARGUMENT...
set -eu

repository_root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
pinned=$(python3 - "$repository_root/mise.toml" <<'PY'
import sys
import tomllib

with open(sys.argv[1], "rb") as file:
    rust = tomllib.load(file)["tools"]["rust"]
print(rust["version"] if isinstance(rust, dict) else rust)
PY
)

active=$(rustc --version 2>/dev/null || true)
case "$active" in
  "rustc $pinned "*)
    echo "rust-builder: cargo with Rust $pinned" >&2
    exec cargo "$@"
    ;;
esac
if command -v mise >/dev/null 2>&1; then
  echo "rust-builder: cargo with Rust $pinned through mise" >&2
  exec mise exec "rust@$pinned" -- cargo "$@"
fi
if command -v rustup >/dev/null 2>&1; then
  echo "rust-builder: cargo with Rust $pinned through rustup" >&2
  RUSTUP_TOOLCHAIN=$pinned exec cargo "$@"
fi
echo "rust-builder: mise.toml pins Rust $pinned, found '${active:-no rustc}'. Install mise or rustup." >&2
exit 1
