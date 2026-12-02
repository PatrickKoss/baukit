-- Append-only, per-tenant hash-chained audit log. See baukit-audit/README.md for the encoding.
--
-- event_version is bigint, and its CHECK keeps it inside the u32 that the chain hash encodes.

SET lock_timeout = '5s';
SET statement_timeout = '1min';

CREATE TABLE IF NOT EXISTS baukit_audit_heads (
    tenant_id text PRIMARY KEY CHECK (length(tenant_id) BETWEEN 1 AND 128),
    seq bigint NOT NULL CHECK (seq >= 0),
    hash bytea NOT NULL CHECK (length(hash) = 32),
    anchor_seq bigint NOT NULL CHECK (anchor_seq >= 1),
    anchor_prev_hash bytea NOT NULL CHECK (length(anchor_prev_hash) = 32),
    CHECK (anchor_seq <= seq + 1)
);

CREATE TABLE IF NOT EXISTS baukit_audit_entries (
    tenant_id text NOT NULL REFERENCES baukit_audit_heads (tenant_id),
    seq bigint NOT NULL CHECK (seq >= 1),
    occurred_at timestamptz NOT NULL,
    data_class text NOT NULL,
    event_type text NOT NULL,
    event_version bigint NOT NULL CHECK (event_version BETWEEN 1 AND 4294967295),
    subject uuid NULL,
    payload jsonb NULL,
    payload_digest bytea NOT NULL CHECK (length(payload_digest) = 32),
    prev_hash bytea NOT NULL CHECK (length(prev_hash) = 32),
    hash bytea NOT NULL CHECK (length(hash) = 32),
    PRIMARY KEY (tenant_id, seq)
);

CREATE INDEX IF NOT EXISTS baukit_audit_entries_subject ON baukit_audit_entries (tenant_id, subject)
    WHERE subject IS NOT NULL;

CREATE TABLE IF NOT EXISTS baukit_audit_subjects (
    tenant_id text NOT NULL,
    subject uuid NOT NULL,
    external_id text NOT NULL CHECK (length(external_id) BETWEEN 1 AND 256),
    PRIMARY KEY (tenant_id, subject),
    UNIQUE (tenant_id, external_id)
);

-- Rows change only two ways: retention redacts an expired payload (the digest stays in the chain),
-- and retention deletes rows below the tenant's anchor.
CREATE OR REPLACE FUNCTION baukit_audit_entries_guard() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'UPDATE' THEN
        IF OLD.payload IS NOT NULL AND NEW.payload IS NULL
            AND (NEW.tenant_id, NEW.seq, NEW.occurred_at, NEW.data_class, NEW.event_type,
                 NEW.event_version, NEW.subject, NEW.payload_digest, NEW.prev_hash, NEW.hash)
                IS NOT DISTINCT FROM
                (OLD.tenant_id, OLD.seq, OLD.occurred_at, OLD.data_class, OLD.event_type,
                 OLD.event_version, OLD.subject, OLD.payload_digest, OLD.prev_hash, OLD.hash)
        THEN
            RETURN NEW;
        END IF;
        RAISE EXCEPTION 'baukit_audit_entries is append-only' USING ERRCODE = 'insufficient_privilege';
    END IF;
    IF TG_OP = 'DELETE' THEN
        IF OLD.seq < (SELECT anchor_seq FROM baukit_audit_heads WHERE tenant_id = OLD.tenant_id) THEN
            RETURN OLD;
        END IF;
        RAISE EXCEPTION 'baukit_audit_entries is append-only' USING ERRCODE = 'insufficient_privilege';
    END IF;
    RAISE EXCEPTION 'baukit_audit_entries is append-only' USING ERRCODE = 'insufficient_privilege';
END;
$$;

CREATE OR REPLACE TRIGGER baukit_audit_entries_guard
    BEFORE UPDATE OR DELETE ON baukit_audit_entries
    FOR EACH ROW EXECUTE FUNCTION baukit_audit_entries_guard();

CREATE OR REPLACE TRIGGER baukit_audit_entries_no_truncate
    BEFORE TRUNCATE ON baukit_audit_entries
    FOR EACH STATEMENT EXECUTE FUNCTION baukit_audit_entries_guard();

-- Heads only move forward and are never deleted.
CREATE OR REPLACE FUNCTION baukit_audit_heads_guard() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'UPDATE' AND NEW.tenant_id = OLD.tenant_id
        AND NEW.seq >= OLD.seq AND NEW.anchor_seq >= OLD.anchor_seq
        AND (NEW.seq > OLD.seq OR NEW.hash = OLD.hash)
        AND (NEW.anchor_seq > OLD.anchor_seq OR NEW.anchor_prev_hash = OLD.anchor_prev_hash)
    THEN
        RETURN NEW;
    END IF;
    RAISE EXCEPTION 'baukit_audit_heads only moves forward' USING ERRCODE = 'insufficient_privilege';
END;
$$;

CREATE OR REPLACE TRIGGER baukit_audit_heads_guard
    BEFORE UPDATE OR DELETE ON baukit_audit_heads
    FOR EACH ROW EXECUTE FUNCTION baukit_audit_heads_guard();

CREATE OR REPLACE TRIGGER baukit_audit_heads_no_truncate
    BEFORE TRUNCATE ON baukit_audit_heads
    FOR EACH STATEMENT EXECUTE FUNCTION baukit_audit_heads_guard();
