-- The login of every process except `migrate`. It owns no table; the grants come from
-- `0031_app_role_grants.sql`. `make db-up` runs this file again, for a volume created without it.
DO $$ BEGIN
    IF to_regrole('{{ context.app_crate }}_app') IS NULL THEN
        CREATE ROLE {{ context.app_crate }}_app;
    END IF;
END $$;
ALTER ROLE {{ context.app_crate }}_app LOGIN PASSWORD 'app' NOSUPERUSER NOCREATEDB NOREPLICATION NOBYPASSRLS NOCREATEROLE;
