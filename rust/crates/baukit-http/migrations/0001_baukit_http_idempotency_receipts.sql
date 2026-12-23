-- Reference schema for baukit-http's PostgresIdempotencyReceipts (feature idempotency-postgres).
--
-- Only products that keep receipts of keyed mutations in this store need the table. Copy this file
-- into the product's own ordered migrations; baukit-http does not migrate on startup.
--
-- The API login needs SELECT, INSERT, UPDATE and DELETE on the table, and so does the login of the
-- maintenance run. No login needs to own it.
--
-- A receipt goes through three states. finished is false only inside the transaction that claimed
-- the key. A finished receipt holds the answer until expires_at. After that the purge clears the
-- answer, and the row refuses the key until forget_at, when the purge deletes it.

SET lock_timeout = '5s';
SET statement_timeout = '1min';

CREATE TABLE IF NOT EXISTS baukit_idempotency_receipts (
    owner text NOT NULL CHECK (length(owner) BETWEEN 1 AND 255),
    operation text NOT NULL CHECK (length(operation) BETWEEN 1 AND 128),
    key_digest bytea NOT NULL CHECK (length(key_digest) = 32),
    fingerprint bytea NOT NULL CHECK (length(fingerprint) = 32),
    finished boolean NOT NULL DEFAULT false,
    status smallint NULL CHECK (status BETWEEN 200 AND 299),
    body bytea NULL,
    expires_at timestamptz NOT NULL,
    forget_at timestamptz NOT NULL,
    PRIMARY KEY (owner, operation, key_digest),
    CHECK (forget_at >= expires_at),
    CHECK ((status IS NULL) = (body IS NULL)),
    CHECK (finished OR status IS NULL)
);

COMMENT ON TABLE baukit_idempotency_receipts IS
    'Answers of keyed mutations for baukit_http::PostgresIdempotencyReceipts; body may hold personal data';

CREATE INDEX IF NOT EXISTS baukit_idempotency_receipts_expires_idx
    ON baukit_idempotency_receipts (expires_at, owner, operation, key_digest)
    WHERE status IS NOT NULL;

CREATE INDEX IF NOT EXISTS baukit_idempotency_receipts_forget_idx
    ON baukit_idempotency_receipts (forget_at, owner, operation, key_digest);

-- A committed claim without an answer could neither run nor replay, so the commit fails instead.
CREATE OR REPLACE FUNCTION baukit_idempotency_receipts_finished() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
    unfinished boolean;
BEGIN
    EXECUTE format(
        'SELECT EXISTS (SELECT 1 FROM %s WHERE owner = $1 AND operation = $2 AND key_digest = $3 AND NOT finished)',
        TG_RELID::regclass
    ) INTO unfinished USING NEW.owner, NEW.operation, NEW.key_digest;
    IF unfinished THEN
        RAISE EXCEPTION 'an idempotency receipt was claimed and not finished'
            USING ERRCODE = 'integrity_constraint_violation';
    END IF;
    RETURN NULL;
END;
$$;

DROP TRIGGER IF EXISTS baukit_idempotency_receipts_finished ON baukit_idempotency_receipts;
CREATE CONSTRAINT TRIGGER baukit_idempotency_receipts_finished
    AFTER INSERT OR UPDATE ON baukit_idempotency_receipts
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW WHEN (NOT NEW.finished)
    EXECUTE FUNCTION baukit_idempotency_receipts_finished();
