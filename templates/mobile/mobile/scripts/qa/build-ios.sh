#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
state_dir="${BAUKIT_QA_STATE_DIR:-$root/mobile/.qa}"
cd "$root/mobile"
qa_build_env() { :; }
# shellcheck source=build-dependencies.sh
source "$root/mobile/scripts/qa/build-dependencies.sh"
api_port="${BAUKIT_QA_API_PORT:-{{ context.qa_ports.api }}}"
{% if context.auth_enabled %}keycloak_port="${BAUKIT_QA_KEYCLOAK_PORT:-{{ context.qa_ports.keycloak }}}"
{% endif %}local_hooks="$root/mobile/scripts/qa/local.sh"
# shellcheck source=/dev/null
[[ ! -f "$local_hooks" ]] || source "$local_hooks"
isolate_metro_cache() {
  local key
  key="$({ env | grep '^EXPO_PUBLIC_' || true; } | LC_ALL=C sort | cksum | cut -d' ' -f1)"
  export TMPDIR="$state_dir/metro-cache/$key"
  mkdir -p "$TMPDIR"
}
sh_quote() {
  printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"
}
ccache_enabled() {
  [[ -z "${BAUKIT_NO_CCACHE:-}" ]] && command -v ccache >/dev/null 2>&1
}

[[ "$(uname -s)" == Darwin ]] || { echo "qa: iOS builds require macOS and Xcode" >&2; exit 1; }

default_configuration=Debug
default_variant="$(python3 "$root/mobile/scripts/qa/default-build-variant.py" "$root/mobile/package.json")"
[[ "$default_variant" != release ]] || default_configuration=Release
configuration="${BAUKIT_QA_IOS_CONFIGURATION:-$default_configuration}"
case "$configuration" in
  Debug|Release) ;;
  *)
    echo "qa: BAUKIT_QA_IOS_CONFIGURATION must be Debug or Release (got $configuration)" >&2
    exit 2
    ;;
esac

derived_data="${BAUKIT_IOS_DERIVED_DATA:-$root/mobile/ios-build}"
export RCT_USE_PREBUILT_RNCORE="${RCT_USE_PREBUILT_RNCORE:-1}"
export RCT_USE_RN_DEP="${RCT_USE_RN_DEP:-1}"
export EXPO_USE_PRECOMPILED_MODULES="${EXPO_USE_PRECOMPILED_MODULES:-1}"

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
fi
export BAUKIT_QA_BUILD=1
export EXPO_PUBLIC_API_URL="http://localhost:$api_port"
{% if context.auth_oidc %}export EXPO_PUBLIC_OIDC_ISSUER="http://localhost:$keycloak_port/realms/{{ context.app_name }}"
export EXPO_PUBLIC_OIDC_CLIENT_ID="{{ context.mobile_client_id }}"
{% elif context.auth_enabled %}export EXPO_PUBLIC_LOCAL_OIDC_ISSUER="http://localhost:$keycloak_port/realms/{{ context.app_name }}"
{% endif %}

qa_build_env
isolate_metro_cache

mkdir -p "$state_dir"
xcode_extra_args=()
if ccache_enabled; then
  export CCACHE_DIR="${CCACHE_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/baukit/ccache}"
  export CCACHE_BASEDIR="${CCACHE_BASEDIR:-$root}"
  export CCACHE_MAXSIZE="${CCACHE_MAXSIZE:-1G}"
  export CCACHE_SLOPPINESS="clang_index_store,file_stat_matches,include_file_ctime,include_file_mtime,ivfsoverlay,pch_defines,modules,system_headers,time_macros"
  export CCACHE_DEPEND=1
  export CCACHE_FILECLONE=1
  export CCACHE_INODECACHE=1
  export USE_CCACHE=1
  mkdir -p "$CCACHE_DIR"
  ccache_wrappers="$state_dir/ccache-wrappers"
  mkdir -p "$ccache_wrappers"
  q_dir="$(sh_quote "$CCACHE_DIR")"
  q_base="$(sh_quote "$CCACHE_BASEDIR")"
  q_max="$(sh_quote "$CCACHE_MAXSIZE")"
  q_slop="$(sh_quote "$CCACHE_SLOPPINESS")"
  cat >"$ccache_wrappers/cc" <<EOF
#!/bin/sh
export CCACHE_DIR=$q_dir
export CCACHE_BASEDIR=$q_base
export CCACHE_MAXSIZE=$q_max
export CCACHE_SLOPPINESS=$q_slop
export CCACHE_DEPEND=1
export CCACHE_FILECLONE=1
export CCACHE_INODECACHE=1
exec ccache clang "\$@"
EOF
  cat >"$ccache_wrappers/cxx" <<EOF
#!/bin/sh
export CCACHE_DIR=$q_dir
export CCACHE_BASEDIR=$q_base
export CCACHE_MAXSIZE=$q_max
export CCACHE_SLOPPINESS=$q_slop
export CCACHE_DEPEND=1
export CCACHE_FILECLONE=1
export CCACHE_INODECACHE=1
exec ccache clang++ "\$@"
EOF
  chmod +x "$ccache_wrappers/cc" "$ccache_wrappers/cxx"
  xcode_extra_args+=(
    "CC=$ccache_wrappers/cc"
    "CXX=$ccache_wrappers/cxx"
  )
fi

compute_prebuild_hash() {
  python3 - "$root/mobile" \
    "$configuration" \
    "${BAUKIT_QA_BUILD:-}" \
    "${APP_VARIANT:-}" \
    "${RCT_USE_PREBUILT_RNCORE:-}" \
    "${RCT_USE_RN_DEP:-}" \
    "${EXPO_USE_PRECOMPILED_MODULES:-}" \
    "${USE_CCACHE:-}" <<'PYHASH'
import hashlib
import sys
from pathlib import Path

mobile = Path(sys.argv[1])
digest = hashlib.sha256()
for label, value in (
    ("configuration", sys.argv[2]),
    ("qa_build", sys.argv[3]),
    ("app_variant", sys.argv[4]),
    ("prebuilt_rncore", sys.argv[5]),
    ("rn_dep", sys.argv[6]),
    ("precompiled_modules", sys.argv[7]),
    ("use_ccache", sys.argv[8]),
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
gradle_output = set(mobile.glob("modules/*/android/build"))
for directory in ("plugins", "assets", "modules"):
    base = mobile / directory
    if base.is_dir():
        candidates.extend(
            sorted(
                path
                for path in base.rglob("*")
                if path.is_file() and gradle_output.isdisjoint(path.parents)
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

take_native_build_lock
qa_install_dependencies
corepack pnpm --dir "$root/mobile" run tokens
prebuild_hash="$(compute_prebuild_hash)"
prebuild_hash_file="$root/mobile/ios/.baukit-prebuild.sha256"
existing_workspace="$(find "$root/mobile/ios" -maxdepth 1 -name '*.xcworkspace' -print -quit 2>/dev/null || true)"
if [[ "${BAUKIT_FORCE_PREBUILD:-0}" != 1 \
  && "${BAUKIT_IOS_FORCE_PREBUILD:-0}" != 1 \
  && -n "$existing_workspace" \
  && -f "$prebuild_hash_file" \
  && "$(<"$prebuild_hash_file")" == "$prebuild_hash" \
  && -f "$root/mobile/ios/Podfile.lock" \
  && -f "$root/mobile/ios/Pods/Manifest.lock" ]] \
  && cmp -s "$root/mobile/ios/Podfile.lock" "$root/mobile/ios/Pods/Manifest.lock"; then
  echo "qa: skipping expo prebuild and pod install (native inputs unchanged: ${prebuild_hash:0:12})"
  node scripts/check-data-protection.mjs ios
else
  rm -f "$prebuild_hash_file"
  CI=1 ./node_modules/.bin/expo prebuild --clean --platform ios --no-install
  node scripts/check-data-protection.mjs ios
  (cd "$root/mobile/ios" && pod install)
  mkdir -p "$root/mobile/ios"
  printf '%s\n' "$prebuild_hash" > "$prebuild_hash_file"
fi

workspace="$(find "$root/mobile/ios" -maxdepth 1 -name '*.xcworkspace' -print -quit)"
[[ -n "$workspace" ]] || { echo "qa: Expo did not produce an Xcode workspace" >&2; exit 1; }
scheme="${BAUKIT_QA_IOS_SCHEME:-}"
if [[ -z "$scheme" && -f "$root/mobile/app.json" ]]; then
  scheme="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("expo", {}).get("name", ""))' "$root/mobile/app.json")"
fi
[[ -n "$scheme" ]] || scheme="$(basename "$workspace" .xcworkspace)"
[[ -n "$scheme" ]] || scheme="$(xcodebuild -workspace "$workspace" -list -json | python3 -c 'import json,sys; print(json.load(sys.stdin)["workspace"]["schemes"][0])')"
[[ -n "$scheme" ]] || { echo "qa: Xcode workspace has no build scheme" >&2; exit 1; }

bundle_overrides="$root/mobile/ios/.xcode.env.updates"
if [[ "$configuration" == Debug ]]; then
  export FORCE_BUNDLING=1
  xcode_extra_args+=("FORCE_BUNDLING=1")
  # Expo's build phase sets SKIP_BUNDLING in Debug and reads this file to undo it:
  # https://github.com/expo/expo/blob/sdk-57/templates/expo-template-bare-minimum/ios/HelloWorld.xcodeproj/project.pbxproj
  printf '%s\n' 'unset SKIP_BUNDLING' 'export EXTRA_PACKAGER_ARGS="--dev false --minify false"' > "$bundle_overrides"
else
  rm -f "$bundle_overrides"
fi

NODE_ENV=production xcodebuild \
  -workspace "$workspace" \
  -scheme "$scheme" \
  -configuration "$configuration" \
  -sdk iphonesimulator \
  -derivedDataPath "$derived_data" \
  ARCHS="$(uname -m)" \
  ONLY_ACTIVE_ARCH=YES \
  CODE_SIGNING_ALLOWED=NO \
  COMPILER_INDEX_STORE_ENABLE=NO \
  DEBUG_INFORMATION_FORMAT=dwarf \
  ${xcode_extra_args[@]+"${xcode_extra_args[@]}"} \
  build 2>&1 | tee "$state_dir/ios-build.log"
if ccache_enabled; then
  ccache -s || true
fi

app="$(find "$derived_data/Build/Products/${configuration}-iphonesimulator" -maxdepth 1 -name '*.app' -print -quit)"
[[ -n "$app" ]] || { echo "qa: iOS build did not produce a Simulator app" >&2; exit 1; }
[[ -f "$app/main.jsbundle" ]] || { echo "qa: $app has no main.jsbundle, so it cannot start without Metro" >&2; exit 1; }
printf '%s\n' "$app" > "$state_dir/ios-app"
echo "qa: built $app"
