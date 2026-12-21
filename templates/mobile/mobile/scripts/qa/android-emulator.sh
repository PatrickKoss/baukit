#!/usr/bin/env bash
# Usage: android-emulator.sh COMMAND... -port PORT ARGS...
# Runs the emulator behind android-adb-relay.py, which owns the adb port PORT + 1. The emulator
# replaces this shell, so it keeps the process id, the output and the exit status.
set -euo pipefail

command=("$@")
index=0
while [[ "${command[index]:?a -port argument is required}" != -port ]]; do
  index=$((index + 1))
done
console_port="${command[index + 1]}"

read -r emulator_adb_port announcement_port < <(
  exec python3 "$(dirname "$0")/android-adb-relay.py" "$console_port" "$$"
) || exit 1
command[index]=-ports
command[index + 1]="$console_port,$emulator_adb_port"
export ANDROID_ADB_SERVER_PORT="$announcement_port"
exec "${command[@]}"
