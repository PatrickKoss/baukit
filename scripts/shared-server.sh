#!/bin/sh
# Usage: shared-server.sh postgres|keycloak CONTAINER
# Holds one server for a program that runs tests: prints how to reach it and removes it when stdin
# closes, which also happens when the program is killed. PostgreSQL prints its URL. Keycloak prints
# the variables of its tests as NAME=VALUE lines and then an empty line.
set -eu

# shellcheck source=scripts/own-session.sh
. "$(dirname -- "$0")/own-session.sh"
# shellcheck source=scripts/nextest-postgres.sh
. "$(dirname -- "$0")/nextest-postgres.sh"
# shellcheck source=scripts/nextest-keycloak.sh
. "$(dirname -- "$0")/nextest-keycloak.sh"

clean_up() {
  trap '' HUP INT TERM
  remove_shared_postgres
  remove_shared_keycloak
}
clean_up_and_exit() {
  clean_up
  trap - EXIT
  exit "$1"
}

trap clean_up EXIT
trap 'clean_up_and_exit 129' HUP
trap 'clean_up_and_exit 130' INT
trap 'clean_up_and_exit 141' PIPE
trap 'clean_up_and_exit 143' TERM
case $1 in
  postgres)
    start_shared_postgres shared-server.sh "$2"
    printf '%s\n' "$BAUKIT_TEST_POSTGRES_SERVER_URL"
    ;;
  keycloak)
    start_shared_keycloak shared-server.sh "$2"
    printf 'BAUKIT_TEST_KEYCLOAK_URL=%s\n' "$BAUKIT_TEST_KEYCLOAK_URL"
    printf 'BAUKIT_TEST_KEYCLOAK_ADMIN_USERNAME=%s\n' "$BAUKIT_TEST_KEYCLOAK_ADMIN_USERNAME"
    printf 'BAUKIT_TEST_KEYCLOAK_ADMIN_PASSWORD=%s\n\n' "$BAUKIT_TEST_KEYCLOAK_ADMIN_PASSWORD"
    ;;
  *)
    echo "shared-server.sh: unknown server $1" >&2
    exit 2
    ;;
esac
cat >/dev/null
