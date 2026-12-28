-- Reference schema for baukit-auth's PostgresClientGrantStore.
--
-- Copy this file into the product's own ordered migrations. It needs none of the other baukit-auth
-- files. Products own migration execution; baukit-auth does not migrate on startup.
--
-- A row is one connection between an account and an OAuth client, for example an AI assistant. The
-- current row of a client has no replaced_at. It stays after it was revoked or expired and keeps the
-- client out until the user connects it again, so no job may delete it. Only the erasure of the
-- account does.
--
-- Baukit does not own the owner table and cannot name it here. Join ownership in a product migration
-- so erasing an owner erases their grants, and a late first contact cannot write one again:
--
--     ALTER TABLE client_grants
--         ADD CONSTRAINT client_grants_owner_fk
--         FOREIGN KEY (owner_id) REFERENCES <owner table> (id) ON DELETE CASCADE NOT VALID;
--     ALTER TABLE client_grants VALIDATE CONSTRAINT client_grants_owner_fk;
--
-- resources is reserved for chosen objects. The store refuses a row that names any.

SET lock_timeout = '5s';
SET statement_timeout = '1min';

CREATE TABLE IF NOT EXISTS client_grants (
    id UUID PRIMARY KEY,
    owner_id UUID NOT NULL,
    issuer TEXT NOT NULL CHECK (octet_length(issuer) BETWEEN 1 AND 512),
    client_id TEXT NOT NULL CHECK (octet_length(client_id) BETWEEN 1 AND 2048),
    label TEXT CHECK (char_length(label) BETWEEN 1 AND 100),
    permissions TEXT[] NOT NULL CHECK (
        cardinality(permissions) <= 64 AND array_position(permissions, NULL) IS NULL
    ),
    resources JSONB NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(resources) = 'object'),
    created_at TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL CHECK (expires_at > created_at),
    last_used_at TIMESTAMPTZ,
    revoked_at TIMESTAMPTZ,
    replaced_at TIMESTAMPTZ
);

COMMENT ON TABLE client_grants IS
    'What each connected OAuth client may do for an account, stored by baukit-auth::PostgresClientGrantStore';

CREATE UNIQUE INDEX IF NOT EXISTS client_grants_current_idx
    ON client_grants (owner_id, issuer, client_id) WHERE replaced_at IS NULL;

CREATE INDEX IF NOT EXISTS client_grants_owner_created_idx
    ON client_grants (owner_id, created_at DESC, id DESC);
