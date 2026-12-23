#!/bin/bash
# Stands in for a product's migrate binary. It runs the statements of release 1 to $1 as the owner of
# the database, like baukit_ops::connect_for_migrations. $2 is the group of the app logins.
set -euo pipefail
deadline=$((SECONDS + 30))
until pg_isready -q; do
  ((SECONDS < deadline)) || { echo 'PostgreSQL refused connections for 30 seconds' >&2; exit 1; }
  sleep 0.2
done
{
  cat <<'SQL'
set client_min_messages = warning;
select set_config('role', owner.rolname, false)
from pg_database join pg_roles as owner on owner.oid = datdba
where datname = current_database() and pg_has_role(session_user, datdba, 'SET');
create table if not exists _sqlx_migrations (version bigint primary key);
create table if not exists items (id bigint generated always as identity primary key, name text);
SQL
  if [ "$1" -ge 2 ]; then
    cat <<'SQL'
grant usage on schema public to :"app_role";
grant select, insert, update, delete on all tables in schema public to :"app_role";
grant usage, select on all sequences in schema public to :"app_role";
alter default privileges in schema public grant select, insert, update, delete on tables to :"app_role";
alter default privileges in schema public grant usage, select on sequences to :"app_role";
revoke all on _sqlx_migrations from :"app_role";
SQL
  fi
  for release in $(seq 3 "$1"); do
    echo "create table if not exists added_by_release_$release (id bigserial primary key, name text);"
  done
  echo "insert into _sqlx_migrations select generate_series(1, $1) on conflict do nothing;"
} | psql -XtAq -v ON_ERROR_STOP=1 -v app_role="$2" >/dev/null
echo "release $1 migrated"
