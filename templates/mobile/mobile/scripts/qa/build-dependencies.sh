# shellcheck shell=bash

native_build_lock_seconds=3600

take_native_build_lock() {
  local lock="${root:?}/mobile/.qa/native-build.lock"
  mkdir -p "${lock%/*}"
  exec 8>>"$lock"
  python3 "$root/mobile/scripts/qa/android-host-lock.py" lock 8 "$lock" "$native_build_lock_seconds" </dev/null
}

# pnpm compares its own records with the lockfile, not with the packages on disk.
IFS= read -r -d '' missing_packages_check <<'CHECK' || true
const { dependencies, devDependencies } = require("./package.json");
const installed = (name) => require("node:fs").existsSync(`node_modules/${name}/package.json`);
const missing = Object.keys({ ...dependencies, ...devDependencies }).filter((name) => !installed(name));
if (missing.length > 0) {
  console.error(`qa: mobile/node_modules lacks ${missing.join(", ")}. Delete mobile/node_modules before you install, because pnpm may skip packages that it installed before`);
  process.exit(1);
}
CHECK

qa_install_dependencies() {
  if [[ -z "${BAUKIT_GATE_STEP:-}" ]]; then
    corepack pnpm --dir "$root/mobile" install --frozen-lockfile
    return
  fi
  pnpm_config_verify_deps_before_run=error corepack pnpm --dir "$root/mobile" exec node -e "$missing_packages_check" && return
  echo "qa: gate step $BAUKIT_GATE_STEP does not install, and mobile/node_modules is missing or older than mobile/pnpm-lock.yaml. Run 'sh scripts/quality-gate.sh --step mobile-install' first" >&2
  return 1
}
