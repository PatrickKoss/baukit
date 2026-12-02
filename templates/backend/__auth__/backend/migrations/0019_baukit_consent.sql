-- Append-only consent history. Erasure deletes an account's rows; nothing updates them.
CREATE TABLE consent_records (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    account TEXT NOT NULL CHECK (octet_length(account) BETWEEN 1 AND 255),
    purpose TEXT NOT NULL CHECK (purpose ~ '^[a-z0-9._:-]{1,64}$'),
    decision TEXT NOT NULL CHECK (decision IN ('granted', 'withdrawn')),
    policy_version TEXT NOT NULL CHECK (policy_version ~ '^[a-z0-9._:-]{1,64}$'),
    source TEXT NOT NULL CHECK (source IN ('user', 'global_privacy_control')),
    recorded_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX consent_records_account ON consent_records (account, id);

CREATE FUNCTION consent_records_append_only() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'consent_records is append-only' USING ERRCODE = '42501';
END;
$$;
CREATE TRIGGER consent_records_no_update BEFORE UPDATE ON consent_records
    FOR EACH ROW EXECUTE FUNCTION consent_records_append_only();
CREATE TRIGGER consent_records_no_truncate BEFORE TRUNCATE ON consent_records
    FOR EACH STATEMENT EXECUTE FUNCTION consent_records_append_only();
