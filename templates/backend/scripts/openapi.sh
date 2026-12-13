#!/bin/sh
set -eu

repository_root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$repository_root"

schema=$(python3 -c 'import tomllib; print(tomllib.load(open("baukit.toml", "rb"))["openapi"]["schema"])')
sh scripts/rust-builder.sh run --manifest-path backend/Cargo.toml -p {{ context.app_name }}-bin --bin openapi -- "$schema"
