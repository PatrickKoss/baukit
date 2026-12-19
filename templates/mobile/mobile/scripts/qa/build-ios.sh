#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
state_dir="${BAUKIT_QA_STATE_DIR:-$root/mobile/.qa}"
cd "$root/mobile"
qa_build_env() { :; }
qa_install_dependencies() {
  corepack pnpm --dir "$root/mobile" install --frozen-lockfile
}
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

[[ "$(uname -s)" == Darwin ]] || { echo "qa: iOS builds require macOS and Xcode" >&2; exit 1; }

configuration="${BAUKIT_QA_IOS_CONFIGURATION:-Debug}"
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
qa_install_dependencies
corepack pnpm --dir "$root/mobile" run tokens
CI=1 ./node_modules/.bin/expo prebuild --clean --platform ios --no-install
node scripts/check-data-protection.mjs ios
(cd "$root/mobile/ios" && pod install)

workspace="$(find "$root/mobile/ios" -maxdepth 1 -name '*.xcworkspace' -print -quit)"
[[ -n "$workspace" ]] || { echo "qa: Expo did not produce an Xcode workspace" >&2; exit 1; }
scheme="${BAUKIT_QA_IOS_SCHEME:-}"
if [[ -z "$scheme" && -f "$root/mobile/app.json" ]]; then
  scheme="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("expo", {}).get("name", ""))' "$root/mobile/app.json")"
fi
[[ -n "$scheme" ]] || scheme="$(basename "$workspace" .xcworkspace)"
[[ -n "$scheme" ]] || scheme="$(xcodebuild -workspace "$workspace" -list -json | python3 -c 'import json,sys; print(json.load(sys.stdin)["workspace"]["schemes"][0])')"
[[ -n "$scheme" ]] || { echo "qa: Xcode workspace has no build scheme" >&2; exit 1; }

mkdir -p "$state_dir"
xcode_extra_args=()
if [[ "$configuration" == Debug ]]; then
  export FORCE_BUNDLING=1
  xcode_extra_args+=("FORCE_BUNDLING=1")
fi
if [[ -z "${BAUKIT_NO_CCACHE:-}" ]] && command -v ccache >/dev/null 2>&1; then
  ccache_wrappers="$state_dir/ccache-wrappers"
  mkdir -p "$ccache_wrappers"
  cat >"$ccache_wrappers/cc" <<'EOF'
#!/bin/sh
exec ccache clang "$@"
EOF
  cat >"$ccache_wrappers/cxx" <<'EOF'
#!/bin/sh
exec ccache clang++ "$@"
EOF
  chmod +x "$ccache_wrappers/cc" "$ccache_wrappers/cxx"
  export CCACHE_DIR="${CCACHE_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/baukit/ccache}"
  mkdir -p "$CCACHE_DIR"
  xcode_extra_args+=(
    "CC=$ccache_wrappers/cc"
    "CXX=$ccache_wrappers/cxx"
    "COMPILER_INDEX_STORE_ENABLE=NO"
  )
fi

NODE_ENV=production xcodebuild \
  -workspace "$workspace" \
  -scheme "$scheme" \
  -configuration "$configuration" \
  -sdk iphonesimulator \
  -derivedDataPath "$derived_data" \
  ARCHS="$(uname -m)" \
  CODE_SIGNING_ALLOWED=NO \
  ${xcode_extra_args[@]+"${xcode_extra_args[@]}"} \
  build 2>&1 | tee "$state_dir/ios-build.log"

app="$(find "$derived_data/Build/Products/${configuration}-iphonesimulator" -maxdepth 1 -name '*.app' -print -quit)"
[[ -n "$app" ]] || { echo "qa: iOS build did not produce a Simulator app" >&2; exit 1; }
printf '%s\n' "$app" > "$state_dir/ios-app"
echo "qa: built $app"
