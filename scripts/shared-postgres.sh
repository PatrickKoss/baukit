#!/bin/sh
# Holds one shared PostgreSQL server for a program that runs tests: prints its URL and removes it
# when stdin closes, which also happens when the program is killed. $1 names the container.
set -eu

# shellcheck source=scripts/own-session.sh
. "$(dirname -- "$0")/own-session.sh"
# shellcheck source=scripts/nextest-postgres.sh
. "$(dirname -- "$0")/nextest-postgres.sh"

clean_up() {
  trap '' HUP INT TERM
  remove_shared_postgres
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
start_shared_postgres shared-postgres.sh "$1"
printf '%s\n' "$BAUKIT_TEST_POSTGRES_SERVER_URL"
cat >/dev/null
