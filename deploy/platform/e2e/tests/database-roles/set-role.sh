#!/usr/bin/env bash
# Usage: set-role.sh. Gives the group of the app logins two memberships WITH INHERIT FALSE and lets CNPG
# reconcile the group. A superuser grants the first, which inRoles lists. A role that is no superuser
# grants the second, which inRoles does not list. Both must stay as they are.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")"
readonly group=databaserole/e2e-roles-app-group

applied() {
  local generation
  generation=$(kubectl -n postgres get "$1" -o jsonpath='{.metadata.generation}')
  kubectl -n postgres wait "$1" --for=jsonpath='{.status.observedGeneration}'="$generation" --timeout=1m
  kubectl -n postgres wait "$1" --for=jsonpath='{.status.applied}'=true --timeout=1m
}
memberships() {
  ./superuser.sh <<'SQL'
select roleid::regrole, inherit_option, set_option
from pg_auth_members where member = 'e2e_roles_app'::regrole order by 1;
SQL
}
as_app() { ./superuser.sh -c 'set session authorization e2e_roles_app_a' "$@" 2>&1; }

kubectl apply -f readers.yaml
applied databaserole/e2e-roles-reader
kubectl -n postgres patch "$group" --type merge -p '{"spec":{"inRoles":["e2e_roles_reader"]}}'
applied "$group"
./superuser.sh <<'SQL'
grant e2e_roles_reader to e2e_roles_app with inherit false;
create role e2e_roles_granter;
create role e2e_roles_auditor admin e2e_roles_granter;
set role e2e_roles_granter;
grant e2e_roles_auditor to e2e_roles_app with inherit false;
set role e2e_roles_schema;
create table for_readers (id int);
revoke all on for_readers from e2e_roles_app;
grant select on for_readers to e2e_roles_reader;
SQL

expected=$'e2e_roles_reader|f|t\ne2e_roles_auditor|f|t'
for limit in 5 6 7; do
  kubectl -n postgres patch "$group" --type merge -p "{\"spec\":{\"connectionLimit\":$limit}}"
  applied "$group"
  [[ $(./superuser.sh -c "select rolconnlimit from pg_roles where rolname = 'e2e_roles_app'") == "$limit" ]]
  seen=$(memberships)
  [[ $(sort <<<"$seen") == "$(sort <<<"$expected")" ]] || { echo "the memberships are: $seen" >&2; exit 1; }
done

if out=$(as_app -c 'select * from for_readers'); then
  echo 'the app login reads the table without SET ROLE' >&2
  exit 1
fi
[[ $out == *'permission denied for table for_readers'* ]] || { echo "$out" >&2; exit 1; }
as_app -c 'set role e2e_roles_reader' -c 'select * from for_readers'
echo 'PASS: the app login has the rights of both roles only after SET ROLE'
