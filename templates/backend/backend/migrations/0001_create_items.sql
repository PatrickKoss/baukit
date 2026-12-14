-- Items are a syncable table, see docs/guide/data-and-sync.md in baukit. owner_id is the
-- UUIDv5 the postgres adapter derives from the owner key; sync_revisions holds each owner's
-- revision counter.

SET lock_timeout = '5s';
SET statement_timeout = '1min';

CREATE TABLE IF NOT EXISTS sync_revisions (
    owner_id UUID PRIMARY KEY,
    last_revision BIGINT NOT NULL DEFAULT 0 CHECK (last_revision >= 0)
);

CREATE TABLE IF NOT EXISTS sync_purge_horizons (
    owner_id UUID PRIMARY KEY REFERENCES sync_revisions (owner_id) ON DELETE CASCADE,
    horizon_revision BIGINT NOT NULL CHECK (horizon_revision > 0),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS items (
    owner_id UUID NOT NULL REFERENCES sync_revisions (owner_id),
    id UUID NOT NULL,
    name TEXT CHECK (length(trim(name)) > 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    deleted_at TIMESTAMPTZ,
    revision BIGINT NOT NULL CHECK (revision > 0),
    CHECK ((deleted_at IS NULL) = (name IS NOT NULL)),
    PRIMARY KEY (owner_id, id)
);

CREATE INDEX IF NOT EXISTS items_sync_idx ON items (owner_id, revision);
