#!/bin/bash
# Usage: probe.sh OWNER RELEASE. With the login in the PG* variables, tries what an app login may and
# may not do in a database of migrate.sh, and exits 1 after the last attempt if one went the other way.
set -uo pipefail
owner=$1
release=$2
wrong=0

deadline=$((SECONDS + 30))
until pg_isready -q; do
  ((SECONDS < deadline)) || { echo 'PostgreSQL refused connections for 30 seconds' >&2; exit 1; }
  sleep 0.2
done

run() { psql -XtAq -v ON_ERROR_STOP=1 -c "$1" 2>&1; }
refused() {
  local out
  if out=$(run "$2"); then
    echo "WRONG $1 worked"
    wrong=1
  elif [[ "$out" == *"$3"* ]]; then
    echo "refused $1"
  else
    echo "WRONG $1 failed for another reason: $out"
    wrong=1
  fi
}
works() {
  local out
  if out=$(run "$2"); then
    echo "works $1"
  else
    echo "WRONG $1 failed: $out"
    wrong=1
  fi
}

refused 'CREATE TABLE' 'begin; create table made_by_app (id int); rollback' 'permission denied for schema public'
refused 'ALTER TABLE' 'begin; alter table items add column extra int; rollback' 'must be owner of table items'
refused 'DROP TABLE' 'begin; drop table items; rollback' 'must be owner of table items'
refused 'TRUNCATE' 'begin; truncate items; rollback' 'permission denied for table items'
refused 'SET ROLE to the owner' "set role $owner" 'permission denied to set role'
refused 'ALTER DATABASE' "begin; alter database ${PGDATABASE} set work_mem = '1MB'; rollback" 'must be owner of database'
refused 'CREATE SCHEMA' 'begin; create schema made_by_app; rollback' 'permission denied for database'
refused 'reading _sqlx_migrations' 'select * from _sqlx_migrations' 'permission denied for table _sqlx_migrations'
refused 'writing _sqlx_migrations' 'delete from _sqlx_migrations' 'permission denied for table _sqlx_migrations'
for table in items $(seq -f 'added_by_release_%g' 3 "$release"); do
  works "$table" "insert into $table (name) values ('a'); update $table set name = 'b'; select * from $table; delete from $table"
done
exit "$wrong"
