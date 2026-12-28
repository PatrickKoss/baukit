#!/bin/sh
# Sourced by scripts/rust-tests.sh, after own-session.sh, to run Rust tests under cargo-nextest
# against one shared Redis server. The caller calls remove_shared_redis in its EXIT trap and in its
# HUP, INT and TERM traps, so the server goes on success, failure and interrupt.

shared_redis_image="redis:8.12.2-alpine@sha256:7c001f908c1ff6b7cb87fabf75dce17abea4de0f4a4a1e26d94a43a7c2a4ddb2"
packages_that_start_redis() { echo "baukit-auth baukit-ratelimit baukit-test"; }
shared_redis_ready_attempts=60
shared_redis_container=

# reap-test-containers.sh keeps a container while its pid label runs the executable its binary
# label names, so the label holds the shell that sources this file.
redis_shell_executable() {
  executable=$(readlink "/proc/$$/exe" 2>/dev/null || true)
  printf '%s\n' "${executable##*/}"
}

# Starts the server with the testcontainers cleanup labels and exports its URL as
# BAUKIT_TEST_REDIS_URL. $1 names the caller in errors; $2, when set, names the container, so an
# interrupt during `docker run` still finds it.
start_shared_redis() {
  if [ -n "${2:-}" ]; then
    shared_redis_container=$2
  fi
  started=$(bash scripts/docker-retry.sh docker run --detach ${2:+--name "$2"} \
    --label dev.baukit.test=true \
    --label "dev.baukit.test.pid=$$" \
    --label "dev.baukit.test.started-at=$(date +%s)" \
    --label "dev.baukit.test.binary=$(redis_shell_executable)" \
    --label "dev.baukit.test.pid-ns=$(readlink /proc/self/ns/pid 2>/dev/null || true)" \
    --label "dev.baukit.test.host=$(uname -n)" \
    --publish 127.0.0.1::6379 \
    "$shared_redis_image" \
    redis-server --databases 512 --save "" --appendonly no)
  shared_redis_container=${2:-$started}
  attempt=0
  until docker exec "$shared_redis_container" redis-cli ping >/dev/null 2>&1; do
    attempt=$((attempt + 1))
    if [ "$attempt" -ge "$shared_redis_ready_attempts" ]; then
      echo "$1: the shared Redis server never became ready" >&2
      docker logs "$shared_redis_container" >&2 || true
      return 1
    fi
    sleep 1
  done
  port=$(docker port "$shared_redis_container" 6379/tcp | sed -n '1s/.*://p')
  if [ -z "$port" ]; then
    echo "$1: could not resolve the shared Redis port" >&2
    return 1
  fi
  BAUKIT_TEST_REDIS_URL="redis://127.0.0.1:$port"
  export BAUKIT_TEST_REDIS_URL
}

remove_shared_redis() {
  [ -z "$shared_redis_container" ] || in_own_session docker rm --force --volumes "$shared_redis_container" >/dev/null 2>&1 || true
}
