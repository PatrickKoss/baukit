#!/usr/bin/env bash
set -euo pipefail

example_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=../../../scripts/expo-ios-conformance.sh
source "$example_dir/../../scripts/expo-ios-conformance.sh"

expo_ios_init "$example_dir" dev.baukit.sqliteconformance
expo_ios_prepare @baukit/data-contracts @baukit/data-contracts-expo-sqlite
expo_ios_build
expo_ios_start_metro
expo_ios_boot
expo_ios_install
expo_ios_launch
expo_ios_await_markers BAUKIT_SQLITE_CONFORMANCE_FAIL BAUKIT_SQLITE_CONFORMANCE_PASS
