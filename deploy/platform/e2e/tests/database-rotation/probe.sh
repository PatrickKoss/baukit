#!/bin/sh
# Logs in with the mounted files on every path, again and again, and names the user but never the
# password.
set -u
while true; do
  version=$(readlink /credentials/..data)
  PGUSER=$(cat /credentials/username)
  PGPASSWORD=$(cat /credentials/password)
  [ "$version" = "$(readlink /credentials/..data)" ] || continue
  export PGUSER PGPASSWORD
  for path in postgres-cluster-rw postgres-cluster-pooler-rw; do
    if out=$(PGHOST=$path.postgres psql -XtAq -v ON_ERROR_STOP=1 -c 'select 1' 2>&1); then
      echo "$PGUSER $path ok"
    else
      echo "$PGUSER $path failed: $(printf '%s' "$out" | tr '\n' ' ')"
    fi
  done
  sleep 1
done
