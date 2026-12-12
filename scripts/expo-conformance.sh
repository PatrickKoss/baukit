# Steps that the Android and iOS runs of the Expo conformance apps share.
# The platform script sources it and sets METRO_PORT and RESULT_SECONDS.
# shellcheck shell=bash

# Arguments: the repository, the example directory, then the workspace packages the app links with
# file: dependencies.
expo_prepare_example() {
  local repo_dir="$1"
  local example_dir="$2"
  shift 2
  local filters=()
  local package
  for package in "$@"; do filters+=(--filter "$package"); done

  if [[ "${BAUKIT_TYPESCRIPT_BUILT:-0}" != 1 ]]; then
    corepack pnpm --dir "$repo_dir/typescript" install --frozen-lockfile
    corepack pnpm --dir "$repo_dir/typescript" "${filters[@]}" run build
  fi
  CI=1 corepack pnpm --dir "$example_dir" install --frozen-lockfile
  corepack pnpm --dir "$example_dir" run typecheck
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
