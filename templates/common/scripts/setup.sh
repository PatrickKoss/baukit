#!/bin/sh
set -eu

repository_root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd -P)

cache_prefix=$(python3 - "$repository_root" <<'PY'
import hashlib
import os
import sys
import tomllib
from pathlib import Path

root = sys.argv[1]
image = tomllib.loads(Path(root, "baukit.toml").read_text()).get("backend", {}).get("image", {})
prefix = image.get("target_cache_prefix")
checkout = hashlib.sha256(root.encode()).hexdigest()[:12]
print(os.environ.get("CARGO_TARGET_CACHE_PREFIX") or (f"{prefix}-{checkout}" if prefix else ""))
PY
)

found_example=false
for example in "$repository_root/.env.example" "$repository_root/web/.env.example" "$repository_root/mobile/.env.example"; do
  if [ ! -f "$example" ]; then
    continue
  fi
  found_example=true
  env_file=${example%.example}
  python3 "$repository_root/scripts/reconcile-env.py" "$example" "$env_file"
done

if [ -n "$cache_prefix" ]; then
  python3 "$repository_root/scripts/reconcile-env.py" \
    --fill "CARGO_TARGET_CACHE_PREFIX=$cache_prefix" \
    "$repository_root/.env.example" "$repository_root/.env"
fi

if [ "$found_example" = "false" ]; then
  echo "setup: no .env.example files found"
else
  echo "setup: local environment files are current"
fi
