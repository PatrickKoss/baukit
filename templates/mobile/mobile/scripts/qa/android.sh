#!/usr/bin/env bash
set -euo pipefail

default_engine=google
known_engines=(google apksim)
scripts="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
action="${1:-}"

usage() {
  echo "usage: $0 start|boot|install|serial|stop, $0 logs DEVICE, $0 engine|version [SETTINGS_FILE]" >&2
  exit 2
}

engine_script() { printf '%s/android-engine-%s.sh\n' "$scripts" "$1"; }

setting_or_default() {
  python3 - "$1" "$default_engine" <<'SETTING'
import sys, tomllib
from pathlib import Path
path = Path(sys.argv[1])
quality = tomllib.loads(path.read_text()).get("quality", {}) if path.is_file() else {}
print(quality.get("android_engine", sys.argv[2]))
SETTING
}

choose_engine() {
  local settings="${1:-$scripts/../../../baukit.toml}" name
  if [[ -n "${ANDROID_ENGINE:-}" && "$ANDROID_ENGINE" != "${BAUKIT_QA_ANDROID_ENGINE:-}" ]]; then
    echo "qa: ANDROID_ENGINE works on the make command line only; in the environment, set BAUKIT_QA_ANDROID_ENGINE" >&2
    exit 2
  fi
  engine="${BAUKIT_QA_ANDROID_ENGINE:-}"
  [[ -n "$engine" ]] || engine="$(setting_or_default "$settings")"
  for name in "${known_engines[@]}"; do
    [[ "$engine" == "$name" ]] || continue
    [[ -f "$(engine_script "$engine")" ]] || {
      echo "qa: the Android engine $engine is not built yet; use $default_engine" >&2
      exit 2
    }
    return 0
  done
  echo "qa: unknown Android engine '$engine'; use one of: ${known_engines[*]}" >&2
  exit 2
}

print_version() {
  local version
  version="$(bash "$(engine_script "$engine")" version)"
  echo "qa: Android engine $engine $version"
}

stop_every_engine() {
  local name script status=0
  for name in "${known_engines[@]}"; do
    script="$(engine_script "$name")"
    [[ "$name" != "$default_engine" && -f "$script" ]] || continue
    bash "$script" stop || status=$?
  done
  script="$(engine_script "$default_engine")"
  ((status != 0)) || exec bash "$script" stop
  bash "$script" stop || true
  exit "$status"
}

case "$action:$#" in
  stop:1) stop_every_engine ;;
  engine:[12])
    choose_engine "${2:-}"
    echo "$engine"
    ;;
  version:[12])
    choose_engine "${2:-}"
    print_version
    ;;
  start:1 | boot:1)
    choose_engine
    print_version
    exec bash "$(engine_script "$engine")" "$action"
    ;;
  install:1 | serial:1 | logs:2)
    choose_engine
    exec bash "$(engine_script "$engine")" "$@"
    ;;
  *) usage ;;
esac
