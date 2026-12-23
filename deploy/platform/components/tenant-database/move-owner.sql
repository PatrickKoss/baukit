\set ON_ERROR_STOP on
SELECT :'database' = current_database() AS connected_to_the_database \gset
\if :connected_to_the_database
\else
  \echo 'connect to the database that you move, with --dbname'
  SELECT 1 / 0;
\endif
SELECT :'database' || '_schema' AS schema_role \gset

BEGIN;
SET LOCAL lock_timeout = '5s';
SELECT format('CREATE ROLE %I NOLOGIN', name)
FROM (VALUES (:'schema_role'), (:'app_role')) AS wanted (name)
WHERE NOT EXISTS (SELECT FROM pg_roles WHERE rolname = name) \gexec
GRANT :"schema_role" TO :"database";
SELECT format('REASSIGN OWNED BY %I TO %I', rolname, :'schema_role')
FROM pg_roles
WHERE NOT rolsuper
  AND (
    rolname = :'database'
    OR oid IN (SELECT member FROM pg_auth_members WHERE roleid = :'database'::regrole)
  ) \gexec
COMMIT;
