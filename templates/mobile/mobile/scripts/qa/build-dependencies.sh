# shellcheck shell=bash

native_build_lock_seconds=3600

take_native_build_lock() {
  local lock="${root:?}/mobile/.qa/native-build.lock"
  mkdir -p "${lock%/*}"
  exec 8>>"$lock"
  python3 "$root/mobile/scripts/qa/android-host-lock.py" lock 8 "$lock" "$native_build_lock_seconds" </dev/null
}

qa_install_dependencies() {
  if [[ -z "${BAUKIT_GATE_STEP:-}" ]]; then
    corepack pnpm --dir "$root/mobile" install --frozen-lockfile
    return
  fi
  pnpm_config_verify_deps_before_run=error corepack pnpm --dir "$root/mobile" exec node -e '' && return
  echo "qa: gate step $BAUKIT_GATE_STEP does not install, and mobile/node_modules is missing or older than mobile/pnpm-lock.yaml. Run 'sh scripts/quality-gate.sh --step mobile-install' first" >&2
  return 1
}
