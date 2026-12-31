#!/usr/bin/env bash
# Installs the pinned Maestro for this user. `version` and `sha256` print the pin.
set -euo pipefail

maestro_version=2.14.0
maestro_sha256=8ec4d45b57d8fe1cabac5063fba93fe8badd1b0768a01918be2c192b28b96500
install_dir="${MAESTRO_DIR:-$HOME/.maestro}"

case "${1:-install}" in
  version)
    echo "$maestro_version"
    exit 0
    ;;
  sha256)
    echo "$maestro_sha256"
    exit 0
    ;;
  install) ;;
  *)
    echo "usage: $0 [install|version|sha256]" >&2
    exit 2
    ;;
esac

download_dir="$(mktemp -d)"
clean_up() {
  trap '' HUP INT TERM
  rm -rf "$download_dir"
}
clean_up_and_exit() {
  clean_up
  trap - EXIT
  exit "$1"
}
trap clean_up EXIT
trap 'clean_up_and_exit 129' HUP
trap 'clean_up_and_exit 130' INT
trap 'clean_up_and_exit 143' TERM
curl --fail --silent --show-error --location --retry 3 --retry-all-errors --output "$download_dir/maestro.zip" \
  "https://github.com/mobile-dev-inc/Maestro/releases/download/cli-$maestro_version/maestro.zip"
actual_sha256="$(shasum -a 256 "$download_dir/maestro.zip" | cut -d' ' -f1)"
[[ "$actual_sha256" == "$maestro_sha256" ]] || {
  echo "qa: maestro.zip has sha256 $actual_sha256, expected $maestro_sha256" >&2
  exit 1
}
unzip -q "$download_dir/maestro.zip" -d "$download_dir"
mkdir -p "$install_dir"
rm -rf "${install_dir:?}/bin" "${install_dir:?}/lib"
mv "$download_dir/maestro/bin" "$download_dir/maestro/lib" "$install_dir/"
echo "qa: installed Maestro $maestro_version; add $install_dir/bin to PATH"
