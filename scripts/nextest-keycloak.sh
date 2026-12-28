#!/bin/sh
# Sourced by scripts/rust-tests.sh, after own-session.sh, to run Rust tests under cargo-nextest
# against one shared Keycloak server. The caller calls remove_shared_keycloak in its EXIT trap and in
# its HUP, INT and TERM traps, so the server goes on success, failure and interrupt.

shared_keycloak_image="quay.io/keycloak/keycloak:26.8.4@sha256:d6fa62cdbf02f731d58ecc23d26dc90d3696a7bd839d6452189ad19b454bb165"
packages_that_start_keycloak() { echo "baukit-auth baukit-erasure baukit-mcp baukit-test"; }
shared_keycloak_admin_username="admin"
shared_keycloak_admin_password="baukit-test-admin"
shared_keycloak_ready_attempts=300
shared_keycloak_container=

# reap-test-containers.sh keeps a container while its pid label runs the executable its binary
# label names, so the label holds the shell that sources this file.
keycloak_shell_executable() {
  executable=$(readlink "/proc/$$/exe" 2>/dev/null || true)
  printf '%s\n' "${executable##*/}"
}

# Starts the server with the testcontainers cleanup labels and exports its URL and bootstrap admin
# credentials as BAUKIT_TEST_KEYCLOAK_URL, BAUKIT_TEST_KEYCLOAK_ADMIN_USERNAME and
# BAUKIT_TEST_KEYCLOAK_ADMIN_PASSWORD. $1 names the caller in errors; $2, when set, names the
# container, so an interrupt during `docker run` still finds it.
start_shared_keycloak() {
  if [ -n "${2:-}" ]; then
    shared_keycloak_container=$2
  fi
  started=$(bash scripts/docker-retry.sh docker run --detach ${2:+--name "$2"} \
    --label dev.baukit.test=true \
    --label "dev.baukit.test.pid=$$" \
    --label "dev.baukit.test.started-at=$(date +%s)" \
    --label "dev.baukit.test.binary=$(keycloak_shell_executable)" \
    --label "dev.baukit.test.pid-ns=$(readlink /proc/self/ns/pid 2>/dev/null || true)" \
    --label "dev.baukit.test.host=$(uname -n)" \
    --env "KC_BOOTSTRAP_ADMIN_USERNAME=$shared_keycloak_admin_username" \
    --env "KC_BOOTSTRAP_ADMIN_PASSWORD=$shared_keycloak_admin_password" \
    --env KC_HOSTNAME_STRICT=false \
    --env "JAVA_OPTS_KC_HEAP=-Xms256m -Xmx768m" \
    --publish 127.0.0.1::8080 \
    "$shared_keycloak_image" \
    start-dev)
  shared_keycloak_container=${2:-$started}
  port=$(docker port "$shared_keycloak_container" 8080/tcp | sed -n '1s/.*://p')
  if [ -z "$port" ]; then
    echo "$1: could not resolve the shared Keycloak port" >&2
    return 1
  fi
  base_url="http://127.0.0.1:$port"
  attempt=0
  until curl --silent --show-error --fail --max-time 2 \
    "$base_url/realms/master/.well-known/openid-configuration" >/dev/null 2>&1; do
    attempt=$((attempt + 1))
    running=$(docker inspect --format '{{.State.Running}}' "$shared_keycloak_container")
    if [ "$running" != true ] || [ "$attempt" -ge "$shared_keycloak_ready_attempts" ]; then
      echo "$1: the shared Keycloak server never became ready, running=$running" >&2
      docker logs "$shared_keycloak_container" >&2 || true
      return 1
    fi
    sleep 1
  done
  BAUKIT_TEST_KEYCLOAK_URL=$base_url
  BAUKIT_TEST_KEYCLOAK_ADMIN_USERNAME=$shared_keycloak_admin_username
  BAUKIT_TEST_KEYCLOAK_ADMIN_PASSWORD=$shared_keycloak_admin_password
  export BAUKIT_TEST_KEYCLOAK_URL
  export BAUKIT_TEST_KEYCLOAK_ADMIN_USERNAME
  export BAUKIT_TEST_KEYCLOAK_ADMIN_PASSWORD
}

remove_shared_keycloak() {
  [ -z "$shared_keycloak_container" ] || in_own_session docker rm --force --volumes "$shared_keycloak_container" >/dev/null 2>&1 || true
}
