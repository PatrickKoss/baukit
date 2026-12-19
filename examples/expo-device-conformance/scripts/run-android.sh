#!/usr/bin/env bash
set -euo pipefail

example_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=../../../scripts/expo-android-conformance.sh
source "$example_dir/../../scripts/expo-android-conformance.sh"

expo_android_run_device "$example_dir"
