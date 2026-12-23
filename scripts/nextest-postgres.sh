#!/bin/sh
# Sourced by the scripts that run Rust tests under cargo-nextest against one shared PostgreSQL
# server (rust-tests.sh, generated-fixture-gate.sh), after own-session.sh. The caller calls
# remove_shared_postgres in its EXIT trap and in its HUP, INT and TERM traps, so the server goes on
# success, failure and interrupt.

shared_postgres_image="postgres:18.7-alpine@sha256:b6972e1115a4ff8eba5d7f7d19184926d1e16d7d1136ae1e1a7ebf286da0f015"
shared_postgres_ready_attempts=120
shared_postgres_container=

# Fails unless `cargo nextest` is the version mise.toml pins. $1 names the caller in the error.
require_pinned_nextest() {
  nextest_pin=$(sed -n 's/^"cargo:cargo-nextest" = "\([^"]*\)"$/\1/p' mise.toml)
  nextest_output=$(cargo nextest --version 2>/dev/null || true)
  nextest_version=$(printf '%s\n' "$nextest_output" | sed -n 's/^cargo-nextest \([^ ]*\).*/\1/p')
  if [ "$nextest_version" != "$nextest_pin" ]; then
    echo "$1: needs cargo-nextest $nextest_pin from mise.toml, found '${nextest_version:-none}'" >&2
    return 1
  fi
}

# reap-test-containers.sh keeps a container while its pid label runs the executable its binary
# label names, so the label holds the shell that sources this file.
shell_executable() {
  executable=$(readlink "/proc/$$/exe" 2>/dev/null || true)
  printf '%s\n' "${executable##*/}"
}

# Starts the server with the testcontainers cleanup labels and exports its superuser URL as
# BAUKIT_TEST_POSTGRES_SERVER_URL. $1 names the caller in the labels and errors; $2, when set,
# names the container, so an interrupt during `docker run` still finds it.
start_shared_postgres() {
  if [ -n "${2:-}" ]; then
    shared_postgres_container=$2
  fi
  started=$(bash scripts/docker-retry.sh docker run --detach ${2:+--name "$2"} \
    --label dev.baukit.test=true \
    --label "dev.baukit.test.pid=$$" \
    --label "dev.baukit.test.started-at=$(date +%s)" \
    --label "dev.baukit.test.binary=$(shell_executable)" \
    --label "dev.baukit.test.pid-ns=$(readlink /proc/self/ns/pid 2>/dev/null || true)" \
    --label "dev.baukit.test.host=$(uname -n)" \
    --env POSTGRES_PASSWORD=postgres \
    --publish 127.0.0.1::5432 \
    "$shared_postgres_image" \
    -c max_connections=2000 -c fsync=off -c synchronous_commit=off -c full_page_writes=off)
  shared_postgres_container=${2:-$started}
  attempt=0
  until docker exec "$shared_postgres_container" pg_isready --host 127.0.0.1 --username postgres >/dev/null 2>&1; do
    attempt=$((attempt + 1))
    if [ "$attempt" -ge "$shared_postgres_ready_attempts" ]; then
      echo "$1: the shared PostgreSQL server never became ready" >&2
      docker logs "$shared_postgres_container" >&2 || true
      return 1
    fi
    sleep 1
  done
  port=$(docker port "$shared_postgres_container" 5432/tcp | sed -n '1s/.*://p')
  BAUKIT_TEST_POSTGRES_SERVER_URL="postgres://postgres:postgres@127.0.0.1:$port/postgres"
  export BAUKIT_TEST_POSTGRES_SERVER_URL
}

remove_shared_postgres() {
  [ -z "$shared_postgres_container" ] || in_own_session docker rm --force --volumes "$shared_postgres_container" >/dev/null 2>&1 || true
}
