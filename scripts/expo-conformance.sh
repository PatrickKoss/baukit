# Steps that the Android and iOS runs of the Expo conformance apps share.
# The platform script sources it and sets METRO_PORT and RESULT_SECONDS.
# shellcheck shell=bash

expo_conformance_packages() {
  case "$1" in
    sqlite)
      EXPO_CONFORMANCE_PACKAGES=(
        @baukit/data-contracts
        @baukit/data-contracts-expo-sqlite
      )
      ;;
    notifications)
      EXPO_CONFORMANCE_PACKAGES=(
        @baukit/localization-core
        @baukit/notifications-core
        @baukit/notifications-expo
      )
      ;;
    device)
      EXPO_CONFORMANCE_PACKAGES=(
        @baukit/a11y-core
        @baukit/async
        @baukit/data-contracts
        @baukit/data-contracts-expo-sqlite
        @baukit/localization-core
        @baukit/notifications-core
        @baukit/notifications-expo
        @baukit/type-guards
      )
      ;;
    *)
      echo "Unknown conformance suite: $1 (expected sqlite, notifications, or device)" >&2
      return 2
      ;;
  esac
}

# Arguments: the repository, the example directory, then the workspace packages the app links with
# file: dependencies.
expo_prepare_example() {
  local repo_dir="$1"
  local example_dir="$2"
  shift 2
  local filters=()
  local package
  for package in "$@"; do filters+=(--filter "$package..."); done

  if [[ "${BAUKIT_TYPESCRIPT_BUILT:-0}" != 1 ]]; then
    corepack pnpm --dir "$repo_dir/typescript" install --frozen-lockfile
    corepack pnpm --dir "$repo_dir/typescript" ${filters[@]+"${filters[@]}"} run build
  fi
  CI=1 corepack pnpm --dir "$example_dir" install --frozen-lockfile
  corepack pnpm --dir "$example_dir" run typecheck
}

expo_prepare_suite() {
  local repo_dir="$1"
  local example_dir="$2"
  local suite="$3"
  expo_conformance_packages "$suite"
  expo_prepare_example "$repo_dir" "$example_dir" "${EXPO_CONFORMANCE_PACKAGES[@]}"
}

expo_await_metro() {
  local metro_deadline=$((SECONDS + 120))
  until curl --fail --silent "http://127.0.0.1:$METRO_PORT/status" | grep -q 'packager-status:running'; do
    if (( SECONDS >= metro_deadline )); then
      echo "Expo development server did not start" >&2
      exit 1
    fi
    sleep 2
  done
}

# Arguments: a command that copies the app's result to the file it is given, that file, the failure
# marker, then every marker this launch must report.
expo_await_markers() {
  local read_result="$1"
  local result="$2"
  local fail_marker="$3"
  shift 3
  local result_deadline=$((SECONDS + RESULT_SECONDS))
  local marker missing
  while (( SECONDS < result_deadline )); do
    "$read_result" "$result"
    if grep -Fq "$fail_marker" "$result"; then
      cat "$result" >&2
      return 1
    fi
    missing=0
    for marker in "$@"; do
      grep -Fq "$marker" "$result" || missing=1
    done
    if (( missing == 0 )); then
      cat "$result"
      return 0
    fi
    sleep 2
  done
  echo "Timed out waiting for: $*" >&2
  return 1
}

# Arguments: the granted launch result file, then the denied launch result file.
# Validates every positive check/vector count from the device output and writes them to
# BAUKIT_GATE_COUNTS when set.
expo_record_device_counts() {
  python3 - "$1" "$2" <<'PYTHON'
import json
import os
import sys
from pathlib import Path


def marker_payload(path: Path, marker: str) -> dict:
    for line in path.read_text(encoding="utf-8").splitlines():
        if line.startswith(f"{marker} "):
            payload = json.loads(line.split(" ", 1)[1])
            if isinstance(payload, dict):
                return payload
            raise SystemExit(f"{marker} payload in {path} is not a JSON object")
    raise SystemExit(f"Missing {marker} in {path}")


def positive_int(payload: dict, key: str, marker: str) -> int:
    value = payload.get(key)
    if type(value) is not int or value <= 0:
        raise SystemExit(f"{marker} must report a positive integer for {key!r}, got {value!r}")
    return value


granted_path = Path(sys.argv[1])
denied_path = Path(sys.argv[2])

sqlite = marker_payload(granted_path, "BAUKIT_SQLITE_CONFORMANCE_PASS")
vectors_granted = marker_payload(granted_path, "BAUKIT_HERMES_VECTORS_PASS")
vectors_denied = marker_payload(denied_path, "BAUKIT_HERMES_VECTORS_PASS")
marker_payload(granted_path, "BAUKIT_NOTIFICATIONS_GRANTED_PASS")
marker_payload(denied_path, "BAUKIT_NOTIFICATIONS_DENIED_PASS")

sqlite_passed = positive_int(sqlite, "passed", "BAUKIT_SQLITE_CONFORMANCE_PASS")
zoned_granted = positive_int(vectors_granted, "zonedTime", "BAUKIT_HERMES_VECTORS_PASS")
plan_granted = positive_int(vectors_granted, "notificationPlan", "BAUKIT_HERMES_VECTORS_PASS")
zoned_denied = positive_int(vectors_denied, "zonedTime", "BAUKIT_HERMES_VECTORS_PASS")
plan_denied = positive_int(vectors_denied, "notificationPlan", "BAUKIT_HERMES_VECTORS_PASS")

if (zoned_granted, plan_granted) != (zoned_denied, plan_denied):
    raise SystemExit(
        "Hermes vector counts disagreed across granted/denied launches: "
        f"({zoned_granted}, {plan_granted}) vs ({zoned_denied}, {plan_denied})"
    )

notification_modes = 2
total = sqlite_passed + zoned_granted + plan_granted + notification_modes
print(
    f"Device conformance counts: {sqlite_passed} SQLite cases, "
    f"{zoned_granted} zonedTime vectors, {plan_granted} notificationPlan vectors, "
    f"{notification_modes} notification permission modes ({total} total)"
)

counts_file = os.environ.get("BAUKIT_GATE_COUNTS", "")
if counts_file:
    with Path(counts_file).open("a", encoding="utf-8") as handle:
        handle.write(f"checked {sqlite_passed} SQLite conformance cases\n")
        handle.write(f"checked {zoned_granted} Hermes zoned-time vectors\n")
        handle.write(f"checked {plan_granted} Hermes notification-plan vectors\n")
        handle.write(f"checked {notification_modes} notification permission modes\n")
PYTHON
}
