# shellcheck shell=bash
# Sourced by registry-mirrors.sh and local-git-http.sh.

platform_docker_retry=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)/scripts/docker-retry.sh

# Usage: platform_pull_missing_images <image> ...
# Pulls each image that is not on this host, and asks again when a registry or the network fails.
# k3d pulls an image only when it is missing, but asks once, so one reset connection would end
# `k3d registry create` or `k3d cluster create`.
platform_pull_missing_images() {
  local image
  for image in "$@"; do
    docker image inspect "$image" >/dev/null 2>&1 ||
      bash "$platform_docker_retry" docker pull --quiet "$image" >/dev/null || return 1
  done
}
