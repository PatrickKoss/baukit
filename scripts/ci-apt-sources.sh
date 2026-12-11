#!/usr/bin/env bash
set -euo pipefail

# Some ubuntu-26.04 runners boot with an empty ubuntu.sources, so apt sees only packages.microsoft.com:
# https://github.com/actions/runner-images/issues/15501
[[ "${GITHUB_ACTIONS:-}" == "true" ]] || { echo "ci-apt-sources.sh only runs on GitHub-hosted runners" >&2; exit 2; }

root="${1:-}"
sources="$root/etc/apt/sources.list.d/ubuntu.sources"
[[ -f "$sources" && ! -s "$sources" ]] || exit 0

codename=$(sed -n 's/^VERSION_CODENAME="\{0,1\}\([a-z]*\)"\{0,1\}$/\1/p' "$root/etc/os-release")
[[ -n "$codename" ]] || { echo "no VERSION_CODENAME in $root/etc/os-release" >&2; exit 1; }
archive=http://archive.ubuntu.com/ubuntu
[[ -s "$root/etc/apt/apt-mirrors.txt" ]] && archive=mirror+file:/etc/apt/apt-mirrors.txt
keyring=/usr/share/keyrings/ubuntu-archive-keyring.gpg

sudo tee "$sources" >/dev/null <<SOURCES
Types: deb
URIs: $archive
Suites: $codename $codename-updates $codename-backports
Components: main universe restricted multiverse
Signed-By: $keyring

Types: deb
URIs: http://security.ubuntu.com/ubuntu
Suites: $codename-security
Components: main universe restricted multiverse
Signed-By: $keyring
SOURCES
echo "Restored the empty $sources for $codename from $archive"
