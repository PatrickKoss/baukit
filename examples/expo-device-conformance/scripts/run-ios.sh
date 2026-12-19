#!/usr/bin/env bash
set -euo pipefail

example_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=../../../scripts/expo-ios-conformance.sh
source "$example_dir/../../scripts/expo-ios-conformance.sh"

expo_ios_run_device "$example_dir"
