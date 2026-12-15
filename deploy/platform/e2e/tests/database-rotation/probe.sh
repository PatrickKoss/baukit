#!/bin/sh
# Logs in with the mounted files on every path, again and again, and names the user but never the
# password. For each new user it also migrates one table, which every earlier user altered before,
# and tries again on the next round until the migration succeeds.
set -u
migrated=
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
  if [ "$PGUSER" != "$migrated" ]; then
    if out=$(PGHOST=postgres-cluster-rw.postgres psql -XtAq -v ON_ERROR_STOP=1 2>&1 <<SQL
set client_min_messages = warning;
set role e2e_rotation;
create table if not exists migrated (id int);
alter table migrated add column if not exists by_$PGUSER int;
SQL
    ); then
      echo "$PGUSER migration ok"
      migrated=$PGUSER
    else
      echo "$PGUSER migration failed: $(printf '%s' "$out" | tr '\n' ' ')"
    fi
  fi
  sleep 1
done
