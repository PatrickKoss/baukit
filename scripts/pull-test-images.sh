#!/bin/sh
# Usage: pull-test-images.sh [PACKAGE]
# Pulls the Redis and Keycloak images that the tests of PACKAGE start, or both without a package.
# testcontainers asks the registry once, and one 502 from Docker Hub fails its test. An image that is
# on this host is not pulled again.
set -eu
cd "$(dirname -- "$0")/.."

# shellcheck source=scripts/nextest-redis.sh
. scripts/nextest-redis.sh
# shellcheck source=scripts/nextest-keycloak.sh
. scripts/nextest-keycloak.sh

package=${1:-}

pull_for() {
  case " $1 " in
    *" ${package:-$1} "*) ;;
    *) return 0 ;;
  esac
  docker image inspect "$2" >/dev/null 2>&1 ||
    bash scripts/docker-retry.sh docker pull --quiet "$2" >/dev/null
}

status=0
pull_for "$(packages_that_start_redis)" "$shared_redis_image" || status=$?
pull_for "$(packages_that_start_keycloak)" "$shared_keycloak_image" || status=$?
exit "$status"
