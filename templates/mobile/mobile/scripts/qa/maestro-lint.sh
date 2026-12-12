#!/usr/bin/env bash
# Checks every flow below mobile/.maestro*. Needs no device.
set -euo pipefail

mobile_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$mobile_dir"
export MAESTRO_CLI_NO_ANALYTICS=1

# Before Maestro 2.13, `maestro check-syntax` takes one flow and does not print its name.
if [[ "${1:-}" == --syntax ]]; then
  output="$(maestro check-syntax "$2" 2>&1)" || {
    echo "qa: $2: $output" >&2
    exit 1
  }
  exit 0
fi

command -v maestro > /dev/null || { echo "qa: Maestro is required to check the flows" >&2; exit 1; }
mapfile -d '' -t flows < <(
  find .maestro* -type f \( -name '*.yaml' -o -name '*.yml' \) ! -name 'config.y*ml' -print0 | sort -z
)
[[ -n "${flows[*]:-}" ]] || { echo "qa: mobile/.maestro has no flows" >&2; exit 1; }

status=0
python3 scripts/qa/maestro-lint.py "${flows[@]}" || status=1
# Fails on a runFlow file that does not exist, which check-syntax accepts.
python3 scripts/qa/maestro-waits.py "${flows[@]}" > /dev/null || status=1
printf '%s\0' "${flows[@]}" |
  xargs -0 -n 1 -P "${BAUKIT_GATE_WORKERS:-2}" bash scripts/qa/maestro-lint.sh --syntax || status=1
exit "$status"
