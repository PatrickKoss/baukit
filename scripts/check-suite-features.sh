#!/usr/bin/env bash
set -euo pipefail

repo_root=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo_root"
python3 -B scripts/cargo_target.py "$repo_root/rust/target"

tree=$(cargo tree --manifest-path rust/Cargo.toml -p baukit-suite --no-default-features -e normal --prefix none)
if grep -E '^(sqlx(-[^ ]+)?|tokio(-[^ ]+)?|reqwest|axum(-[^ ]+)?|utoipa(-[^ ]+)?|baukit-(jobs|http|egress|ratelimit|runtime|erasure|credential-vault)) v' <<< "$tree"; then
  echo "baukit-suite domain build includes runtime dependencies" >&2
  exit 1
fi

combinations=(none postgres runtime delivery http jobs platform member-copy all)
for feature in "${combinations[@]}"; do
  args=(--manifest-path rust/Cargo.toml -p baukit-suite --lib --no-default-features)
  case "$feature" in
    none)
      cargo clippy "${args[@]}" -- -D warnings
      ;;
    all)
      cargo clippy "${args[@]}" --all-features -- -D warnings
      ;;
    *)
      cargo check "${args[@]}" --features "$feature"
      ;;
  esac
done

cargo clippy --manifest-path rust/Cargo.toml -p baukit-test --features suite --lib -- -D warnings

# A separate consumer keeps the suite's test adapters from enabling runtime features.
consumer=$(mktemp -d)
cleanup() {
  trap '' HUP INT TERM
  local status=$1
  if [[ -f "$consumer/Cargo.toml" ]]; then
    cargo clean --manifest-path "$consumer/Cargo.toml" --target-dir "$repo_root/rust/target" -p suite-domain-consumer || status=$?
  fi
  rm -rf "$consumer"
  trap - EXIT
  exit "$status"
}
trap 'cleanup "$?"' EXIT
trap 'cleanup 129' HUP
trap 'cleanup 130' INT
trap 'cleanup 143' TERM
mkdir "$consumer/src"
cp scripts/fixtures/suite-domain.rs "$consumer/src/lib.rs"
python3 - "$repo_root" "$consumer" <<'PYTHON'
import json
import sys
from pathlib import Path

root, consumer = map(Path, sys.argv[1:])
(consumer / "Cargo.toml").write_text(
    '[package]\nname = "suite-domain-consumer"\nversion = "0.0.0"\nedition = "2024"\n'
    '[workspace]\n[dependencies]\n'
    f'baukit-suite = {{ path = {json.dumps(str(root / "rust/crates/baukit-suite"))}, default-features = false }}\n'
    'serde = { version = "1", features = ["derive"] }\nserde_json = "1"\n'
)
PYTHON
cp rust/Cargo.lock "$consumer/Cargo.lock"
cargo test --manifest-path "$consumer/Cargo.toml" --target-dir "$repo_root/rust/target" --offline
cargo clippy --manifest-path "$consumer/Cargo.toml" --target-dir "$repo_root/rust/target" --offline --all-targets -- -D warnings
[[ -z "${BAUKIT_GATE_COUNTS:-}" ]] || echo "checked ${#combinations[@]} feature sets" >>"$BAUKIT_GATE_COUNTS"
