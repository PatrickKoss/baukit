#!/bin/sh
# Holds one shared PostgreSQL server for a program that runs tests: prints its URL and removes it
# when stdin closes, which also happens when the program is killed. $1 names the container.
set -eu

# shellcheck source=scripts/nextest-postgres.sh
. "$(dirname -- "$0")/nextest-postgres.sh"

trap remove_shared_postgres EXIT
trap 'exit 130' INT
trap 'exit 141' PIPE
trap 'exit 143' TERM
start_shared_postgres shared-postgres.sh "$1"
printf '%s\n' "$BAUKIT_TEST_POSTGRES_SERVER_URL"
cat >/dev/null
