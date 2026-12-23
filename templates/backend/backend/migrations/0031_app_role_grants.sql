-- The api{% if context.worker %}, the worker{% endif %} and the purges log in as a member of {{ context.app_crate }}_app, or as that role. The
-- login that runs the migrations owns the tables. A table of a later migration gets its rights
-- from the default privileges.
SET lock_timeout = '5s';
SET statement_timeout = '1min';

DO $$ BEGIN
    IF to_regrole('{{ context.app_crate }}_app') IS NULL THEN
        RAISE EXCEPTION 'role {{ context.app_crate }}_app is missing: run `make db-up` for the compose database, or create the role on the server before you run the migrations again'
            USING ERRCODE = 'undefined_object';
    END IF;
    EXECUTE format('GRANT CONNECT ON DATABASE %I TO {{ context.app_crate }}_app', current_database());
END $$;

GRANT USAGE ON SCHEMA public TO {{ context.app_crate }}_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {{ context.app_crate }}_app;
GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO {{ context.app_crate }}_app;
ALTER DEFAULT PRIVILEGES IN SCHEMA public
    GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO {{ context.app_crate }}_app;
ALTER DEFAULT PRIVILEGES IN SCHEMA public
    GRANT USAGE, SELECT ON SEQUENCES TO {{ context.app_crate }}_app;

REVOKE ALL ON _sqlx_migrations FROM {{ context.app_crate }}_app;
{% if context.auth_enabled %}
-- The audit purge clears expired payloads and deletes old rows. Nothing else changes an entry.
REVOKE UPDATE ON baukit_audit_entries FROM {{ context.app_crate }}_app;
GRANT UPDATE (payload) ON baukit_audit_entries TO {{ context.app_crate }}_app;
REVOKE DELETE ON baukit_audit_heads FROM {{ context.app_crate }}_app;
REVOKE UPDATE ON consent_records FROM {{ context.app_crate }}_app;
{% endif -%}
