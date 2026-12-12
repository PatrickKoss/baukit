#!/bin/sh
# Logs in with the mounted files on every path, again and again. A new file content starts a new
# generation, and the output names only its number.
set -u
generation=0
last=
while true; do
  PGUSER=$(cat /credentials/username)
  PGPASSWORD=$(cat /credentials/password)
  export PGUSER PGPASSWORD
  [ "$PGPASSWORD" = "$last" ] || generation=$((generation + 1))
  last=$PGPASSWORD
  for path in postgres-cluster-rw postgres-cluster-pooler-rw; do
    if out=$(PGHOST=$path.postgres psql -XtAq -v ON_ERROR_STOP=1 -c 'select 1' 2>&1); then
      echo "generation $generation $path ok"
    else
      echo "generation $generation $path failed: $(printf '%s' "$out" | tr '\n' ' ')"
    fi
  done
  sleep 1
done
