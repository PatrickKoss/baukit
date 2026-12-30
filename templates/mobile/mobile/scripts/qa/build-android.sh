#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
state_dir="${BAUKIT_QA_STATE_DIR:-$root/mobile/.qa}"
cd "$root/mobile"
qa_gradle_args=()
default_apk_variant="$(python3 "$root/mobile/scripts/qa/default-build-variant.py" "$root/mobile/package.json")"
qa_apk_variant="${BAUKIT_QA_APK_VARIANT:-$default_apk_variant}"
qa_bundle_entry="${BAUKIT_QA_BUNDLE_ENTRY:-node_modules/expo-router/entry.js}"
qa_build_env() { :; }
# shellcheck source=build-dependencies.sh
source "$root/mobile/scripts/qa/build-dependencies.sh"
api_port="${BAUKIT_QA_API_PORT:-{{ context.qa_ports.api }}}"
{% if context.auth_enabled %}keycloak_port="${BAUKIT_QA_KEYCLOAK_PORT:-{{ context.qa_ports.keycloak }}}"
{% endif %}local_hooks="$root/mobile/scripts/qa/local.sh"
# shellcheck source=/dev/null
[[ ! -f "$local_hooks" ]] || source "$local_hooks"
[[ "$qa_apk_variant" =~ ^(release|debug)$ ]] || { echo "qa: qa_apk_variant must be release or debug" >&2; exit 2; }
isolate_metro_cache() {
  local key
  key="$({ env | grep '^EXPO_PUBLIC_' || true; } | LC_ALL=C sort | cksum | cut -d' ' -f1)"
  export TMPDIR="$state_dir/metro-cache/$key"
  mkdir -p "$TMPDIR"
}

sdk_root="${ANDROID_SDK_ROOT:-${ANDROID_HOME:-}}"
if [[ -z "$sdk_root" && -f "$state_dir/android-home" ]]; then
  sdk_root="$(<"$state_dir/android-home")"
fi
[[ -n "$sdk_root" ]] || { echo "qa: run 'make qa-android-setup' first" >&2; exit 1; }
architecture="${BAUKIT_ANDROID_ARCH:-${BAUKIT_QA_ANDROID_ARCHITECTURE:-}}"
if [[ -z "$architecture" && -f "$state_dir/android-architecture" ]]; then
  architecture="$(<"$state_dir/android-architecture")"
fi
if [[ -z "$architecture" ]]; then
  if [[ "$qa_apk_variant" == release && ( -n "${BAUKIT_QA_APK_VARIANT:-}" || "$default_apk_variant" == debug ) ]]; then
    architecture="arm64-v8a"
  else
    architecture="x86_64"
  fi
fi

export ANDROID_HOME="$sdk_root"
export ANDROID_SDK_ROOT="$sdk_root"
export BAUKIT_QA_BUILD=1
export EXPO_PUBLIC_API_URL="http://localhost:$api_port"
{% if context.auth_oidc %}export EXPO_PUBLIC_OIDC_ISSUER="http://localhost:$keycloak_port/realms/{{ context.app_name }}"
export EXPO_PUBLIC_OIDC_CLIENT_ID="{{ context.mobile_client_id }}"
{% elif context.auth_enabled %}export EXPO_PUBLIC_LOCAL_OIDC_ISSUER="http://localhost:$keycloak_port/realms/{{ context.app_name }}"
{% endif %}

if [[ -f "$root/mobile/.env" ]]; then
  set -a
  # The developer-owned .env is optional and absent when shellcheck runs.
  # shellcheck source=/dev/null
  source "$root/mobile/.env"
  set +a
  export EXPO_PUBLIC_API_URL="http://localhost:$api_port"
{% if context.auth_oidc %}  export EXPO_PUBLIC_OIDC_ISSUER="http://localhost:$keycloak_port/realms/{{ context.app_name }}"
  export EXPO_PUBLIC_OIDC_CLIENT_ID="{{ context.mobile_client_id }}"
{% elif context.auth_enabled %}export EXPO_PUBLIC_LOCAL_OIDC_ISSUER="http://localhost:$keycloak_port/realms/{{ context.app_name }}"
{% endif %}
fi
export BAUKIT_QA_BUILD=1
qa_build_env
isolate_metro_cache

compute_prebuild_hash() {
  python3 - "$root/mobile" "$qa_apk_variant" "$architecture" "${BAUKIT_QA_BUILD:-}" "${APP_VARIANT:-}" <<'PYHASH'
import hashlib
import sys
from pathlib import Path

mobile = Path(sys.argv[1])
digest = hashlib.sha256()
for label, value in (
    ("apk_variant", sys.argv[2]),
    ("architecture", sys.argv[3]),
    ("qa_build", sys.argv[4]),
    ("app_variant", sys.argv[5]),
):
    digest.update(f"{label}={value}\0".encode())

candidates: list[Path] = []
for name in ("app.json", "package.json", "pnpm-lock.yaml", "privacy-manifest.json", "eas.json"):
    candidate = mobile / name
    if candidate.is_file():
        candidates.append(candidate)
parent_lock = mobile.parent / "pnpm-lock.yaml"
if parent_lock.is_file():
    candidates.append(parent_lock)
for candidate in sorted(mobile.glob("app.config.*")):
    if candidate.is_file():
        candidates.append(candidate)
product_ts = mobile / "src/product.ts"
if product_ts.is_file():
    candidates.append(product_ts)
not_in_the_app = {
    folder for name in ("build", "src/test") for folder in mobile.glob(f"modules/*/android/{name}")
}
for directory in ("plugins", "assets", "modules"):
    base = mobile / directory
    if base.is_dir():
        candidates.extend(
            sorted(
                path
                for path in base.rglob("*")
                if path.is_file() and not_in_the_app.isdisjoint(path.parents)
            )
        )

seen: set[Path] = set()
for path in candidates:
    resolved = path.resolve()
    if resolved in seen:
        continue
    seen.add(resolved)
    rel = path.relative_to(mobile.parent) if path.is_relative_to(mobile.parent) else path
    digest.update(str(rel).encode() + b"\0")
    digest.update(path.read_bytes() + b"\0")

print(digest.hexdigest())
PYHASH
}

compute_gradle_cache_key() {
  python3 - "$root/mobile" <<'PYKEY'
import hashlib
import json
import re
import sys
from pathlib import Path

mobile = Path(sys.argv[1])
rn_version = "unknown"
expo_version = "unknown"
pkg_file = mobile / "package.json"
if pkg_file.is_file():
    try:
        pkg = json.loads(pkg_file.read_text(encoding="utf-8"))
        deps = {**pkg.get("devDependencies", {}), **pkg.get("dependencies", {})}
        if isinstance(deps.get("react-native"), str):
            rn_version = deps["react-native"]
        if isinstance(deps.get("expo"), str):
            expo_version = deps["expo"]
    except (OSError, ValueError):
        pass

gradle_version = "unknown"
wrapper = mobile / "android/gradle/wrapper/gradle-wrapper.properties"
if wrapper.is_file():
    text = wrapper.read_text(encoding="utf-8", errors="replace")
    match = re.search(r"gradle-([0-9][0-9A-Za-z._-]*)-(?:bin|all)\.zip", text)
    if match:
        gradle_version = match.group(1)

agp_version = "unknown"
build_gradle = mobile / "android/build.gradle"
if build_gradle.is_file():
    text = build_gradle.read_text(encoding="utf-8", errors="replace")
    match = re.search(r"com\.android\.tools\.build:gradle:([0-9][0-9A-Za-z._-]*)", text)
    if match:
        agp_version = match.group(1)

raw = f"rn={rn_version}|expo={expo_version}|gradle={gradle_version}|agp={agp_version}"
short_hash = hashlib.sha256(raw.encode()).hexdigest()[:12]
slug = re.sub(r"[^A-Za-z0-9._-]+", "_", f"rn-{rn_version}-gradle-{gradle_version}").strip("_")
print(f"{slug}-{short_hash}")
PYKEY
}

take_native_build_lock
qa_install_dependencies
corepack pnpm --dir "$root/mobile" run tokens
prebuild_hash="$(compute_prebuild_hash)"
prebuild_hash_file="$root/mobile/android/.baukit-prebuild.sha256"
if [[ "${BAUKIT_FORCE_PREBUILD:-0}" != 1 && -x "$root/mobile/android/gradlew" && -f "$prebuild_hash_file" && "$(<"$prebuild_hash_file")" == "$prebuild_hash" ]]; then
  echo "qa: skipping expo prebuild (native inputs unchanged: ${prebuild_hash:0:12})"
else
  rm -f "$prebuild_hash_file"
  CI=1 ./node_modules/.bin/expo prebuild --clean --platform android --no-install
  mkdir -p "$root/mobile/android"
  printf '%s\n' "$prebuild_hash" > "$prebuild_hash_file"
fi
node scripts/check-data-protection.mjs android

cache_root="${XDG_CACHE_HOME:-$HOME/.cache}/baukit"
if [[ -z "${BAUKIT_QA_GRADLE_BUILD_CACHE:-}" ]]; then
  gradle_cache_key="$(compute_gradle_cache_key)"
  export BAUKIT_QA_GRADLE_BUILD_CACHE="$cache_root/gradle-build-cache/$gradle_cache_key"
else
  export BAUKIT_QA_GRADLE_BUILD_CACHE
fi
mkdir -p "$BAUKIT_QA_GRADLE_BUILD_CACHE"

case "${BAUKIT_NO_CCACHE:-}" in
  1 | true | TRUE | yes | YES) ;;
  *)
    if command -v ccache >/dev/null 2>&1; then
      export CCACHE_DIR="${CCACHE_DIR:-$cache_root/ccache}"
      export CCACHE_BASEDIR="${CCACHE_BASEDIR:-$root}"
      mkdir -p "$CCACHE_DIR"
    fi
    ;;
esac

gradle_workers="${BAUKIT_QA_GRADLE_WORKERS:-2}"
[[ "$gradle_workers" =~ ^[1-9][0-9]*$ ]] || {
  echo "qa: BAUKIT_QA_GRADLE_WORKERS must be a positive integer" >&2
  exit 2
}
extra_gradle_args=()
if [[ -n "${BAUKIT_QA_GRADLE_ARGS:-}" ]]; then
  read -ra extra_gradle_args <<<"$BAUKIT_QA_GRADLE_ARGS"
fi

gradle=(bash "$root/mobile/scripts/android-java.sh" "$root/mobile/android/gradlew" -p "$root/mobile/android"
  --no-daemon --build-cache --init-script "$root/mobile/scripts/qa/build-cache.init.gradle"
  "-Dorg.gradle.jvmargs=-Xmx4096m -XX:MaxMetaspaceSize=1536m -XX:+UseParallelGC -XX:ActiveProcessorCount=$gradle_workers"
  -Pkotlin.compiler.execution.strategy=in-process
  --max-workers "$gradle_workers"
  -PreactNativeDevServerIp=127.0.0.1 "${extra_gradle_args[@]}" "${qa_gradle_args[@]}")
if [[ -n "${BAUKIT_QA_NATIVE_JOBS:-}" ]]; then
  export BAUKIT_QA_NATIVE_JOBS
  gradle+=(--init-script "$root/mobile/scripts/qa/native-jobs.init.gradle")
fi

run_gradle() {
  if [[ -z "${BAUKIT_QA_GRADLE_LOG:-}" ]]; then
    "$@"
    return
  fi
  "$@" 2>&1 | tee -a "$BAUKIT_QA_GRADLE_LOG"
}

embed_js_bundle() {
  local assets="$root/mobile/android/app/src/main/assets"
  mkdir -p "$assets"
  ./node_modules/.bin/expo export:embed --platform android --dev false --minify false \
    --max-workers "$gradle_workers" \
    --entry-file "$qa_bundle_entry" \
    --bundle-output "$assets/index.android.bundle" \
    --assets-dest "$root/mobile/android/app/src/main/res"
  node scripts/check-js-bundle.mjs "$assets/index.android.bundle"
}

if [[ -n "${BAUKIT_QA_GRADLE_LOG:-}" ]]; then
  mkdir -p "$(dirname "$BAUKIT_QA_GRADLE_LOG")"
  : > "$BAUKIT_QA_GRADLE_LOG"
fi
if [[ -n "${BAUKIT_QA_UNIT_TEST_MODULES:-}" ]]; then
  export BAUKIT_QA_UNIT_TEST_MODULES
  NODE_ENV=production run_gradle "${gradle[@]}" --continue \
    --init-script "$root/mobile/scripts/qa/module-tests.init.gradle" \
    -PreactNativeArchitectures="$architecture" :testLocalModules
  exit
fi
if [[ "$qa_apk_variant" == debug ]]; then
  embed_js_bundle
  NODE_ENV=production run_gradle "${gradle[@]}" -PreactNativeArchitectures="$architecture" assembleDebug
else
  rm -f "$root/mobile/android/app/src/main/assets/index.android.bundle"
  rm -rf "$root/mobile/android/app/build/generated/assets/react"
  if [[ "${BAUKIT_QA_ASSEMBLE_DEBUG:-0}" == 1 ]]; then
    NODE_ENV=production run_gradle "${gradle[@]}" --stacktrace -PreactNativeArchitectures="$architecture" assembleDebug assembleRelease
  else
    NODE_ENV=production run_gradle "${gradle[@]}" -PreactNativeArchitectures="$architecture" assembleRelease
  fi
fi

apk="$root/mobile/android/app/build/outputs/apk/$qa_apk_variant/app-$qa_apk_variant.apk"
[[ -f "$apk" ]] || { echo "qa: Android build did not produce $apk" >&2; exit 1; }
echo "qa: built $apk"
