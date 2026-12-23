\set ON_ERROR_STOP on
SELECT :'database' || '_schema' AS schema_role \gset
SELECT
  EXISTS (
    SELECT FROM pg_database
    WHERE datname = :'database' AND datname = current_database() AND datdba = :'schema_role'::regrole
  ) AS database_moved,
  NOT EXISTS (
    SELECT FROM pg_class
    WHERE relnamespace = 'public'::regnamespace AND relkind IN ('r', 'p', 'v', 'm', 'S', 'f')
      AND relowner <> :'schema_role'::regrole
      AND NOT EXISTS (SELECT FROM pg_depend WHERE classid = 'pg_class'::regclass AND objid = pg_class.oid AND deptype = 'e')
  ) AS tables_moved,
  EXISTS (
    SELECT FROM pg_default_acl, aclexplode(defaclacl)
    WHERE defaclrole = :'schema_role'::regrole AND defaclobjtype = 'r' AND grantee = :'app_role'::regrole
  ) AS later_tables_granted \gset
\if :database_moved
\else
  \echo 'the schema role does not own the database, run move-owner.sql and set Database.spec.owner'
\endif
\if :tables_moved
\else
  \echo 'another role owns a table in public, run move-owner.sql'
\endif
\if :later_tables_granted
\else
  \echo 'the schema role has no default privileges for the app role, release the grants migration'
\endif
SELECT 1 / (:'database_moved'::boolean AND :'tables_moved'::boolean AND :'later_tables_granted'::boolean)::int AS ready;

REVOKE :"schema_role" FROM :"database";
