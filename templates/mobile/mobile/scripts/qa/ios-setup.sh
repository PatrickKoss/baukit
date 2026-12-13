#!/usr/bin/env bash
# Checks this Mac for everything `make e2e-ios` needs and prints an install command per missing item.
# It has to run on bash 3.2, the version macOS ships, to report that version.
set -euo pipefail

mobile_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
minimum_bash_major=5
minimum_macos=26.6
minimum_node_major=24
minimum_java_major=17
minimum_free_gib=12
kib_per_gib=1048576
missing_count=0
needs_homebrew=0

[[ "$(uname -s)" == Darwin ]] || { echo "qa: iOS Simulator requires macOS and Xcode" >&2; exit 1; }

missing() {
  missing_count=$((missing_count + 1))
  [[ "$2" != "brew "* ]] || needs_homebrew=1
  printf 'qa: missing %s\n      fix: %s\n' "$1" "$2" >&2
}

first_number() {
  local digits="${1#"${1%%[0-9]*}"}"
  digits="${digits%%[^0-9]*}"
  echo "${digits:-0}"
}

macos_supports_current_xcode() {
  local major="${1%%.*}" minor
  minor="$(first_number "${1#"$major"}")"
  ((major > ${minimum_macos%%.*} || (major == ${minimum_macos%%.*} && minor >= ${minimum_macos#*.})))
}

has_ios_runtime() {
  local runtimes
  runtimes="$(xcrun simctl list runtimes available 2>/dev/null || true)"
  grep -q '^iOS ' <<<"$runtimes"
}

check_xcode() {
  local macos_version
  if xcodebuild -version >/dev/null 2>&1; then
    has_ios_runtime || missing "an iOS Simulator runtime" "xcodebuild -downloadPlatform iOS"
    return 0
  fi
  macos_version="$(sw_vers -productVersion)"
  macos_supports_current_xcode "$macos_version" ||
    missing "macOS $minimum_macos, which Xcode 27 needs (this Mac runs $macos_version)" \
      "open System Settings > General > Software Update"
  missing "Xcode, or its setup is not finished" \
    "install Xcode from the App Store, then run: sudo xcode-select -s /Applications/Xcode.app && sudo xcodebuild -license accept && sudo xcodebuild -runFirstLaunch"
}

check_bash() {
  ((BASH_VERSINFO[0] >= minimum_bash_major)) ||
    missing "bash $minimum_bash_major (PATH finds bash $BASH_VERSION)" \
      "brew install bash, then open a new terminal so that Homebrew's bin directory comes before /bin in PATH"
}

check_build_tools() {
  local node_version
  python3 --version >/dev/null 2>&1 || missing "python3" "xcode-select --install"
  pod --version >/dev/null 2>&1 || missing "CocoaPods" "brew install cocoapods"
  node_version="$(node --version 2>/dev/null || true)"
  (($(first_number "$node_version") >= minimum_node_major)) ||
    missing "Node.js $minimum_node_major or newer (found ${node_version:-none})" "brew install node"
  corepack --version >/dev/null 2>&1 || missing "Corepack" "npm install --global corepack@VERSION, with the version from .github/corepack/package.json"
}

check_maestro() {
  local java_version installed_version pinned_version
  java_version="$(java -version 2>&1 | grep -m 1 ' version "' || true)"
  (($(first_number "$java_version") >= minimum_java_major)) ||
    missing "Java $minimum_java_major or newer, which Maestro runs on" "brew install --cask temurin@25"
  pinned_version="$(bash "$mobile_dir/scripts/qa/install-maestro.sh" version)"
  if [[ -z "$(command -v maestro || true)" ]]; then
    missing "Maestro $pinned_version" "bash $mobile_dir/scripts/qa/install-maestro.sh, then add ~/.maestro/bin to PATH"
    return 0
  fi
  installed_version="$(MAESTRO_CLI_NO_ANALYTICS=1 maestro --version 2>/dev/null | tail -n 1 || true)"
  [[ "$installed_version" == "$pinned_version" ]] ||
    missing "Maestro $pinned_version (found ${installed_version:-a Maestro that does not start})" \
      "bash $mobile_dir/scripts/qa/install-maestro.sh, then add ~/.maestro/bin to PATH"
}

check_disk() {
  local free_gib
  free_gib="$(df -Pk "$mobile_dir" | awk -v unit="$kib_per_gib" 'NR == 2 { print int($4 / unit) }')"
  ((free_gib >= minimum_free_gib)) ||
    missing "free disk space: $minimum_free_gib GiB needed, $free_gib GiB free" \
      "delete unused files, for example old simulators with: xcrun simctl delete unavailable"
}
{% if context.backend %}
check_backend_tools() {
  cargo --version >/dev/null 2>&1 || missing "Rust" "brew install rustup && rustup default stable"
  if ! command -v docker >/dev/null; then
    missing "Docker" "brew install --cask docker-desktop, then start Docker Desktop"
  elif ! docker info >/dev/null 2>&1; then
    missing "a running Docker" "open -a Docker"
  fi
}
{% endif %}
check_xcode
check_bash
check_build_tools
check_maestro
check_disk
{% if context.backend %}check_backend_tools
{% endif %}
if ((needs_homebrew)) && ! command -v brew >/dev/null; then
  missing "Homebrew, which the brew commands need" "follow https://brew.sh"
fi
if ((missing_count > 0)); then
  echo "qa: $missing_count missing on this Mac; fix them and run 'make qa-ios-setup' again" >&2
  exit 1
fi
echo "qa: this Mac has everything the iOS targets need"
