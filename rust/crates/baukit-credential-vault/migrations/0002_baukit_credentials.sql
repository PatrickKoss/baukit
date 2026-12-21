-- Credentials that `PostgresCredentialVault` seals. Copy it after 0001 when the product uses that adapter.

SET lock_timeout = '5s';
SET statement_timeout = '1min';

CREATE TABLE IF NOT EXISTS baukit_credentials (
    scope_id uuid PRIMARY KEY,
    owner_id uuid NOT NULL,
    record_id uuid NOT NULL,
    ring text NOT NULL,
    -- The type of baukit_data_keys.version.
    -- squawk-ignore prefer-bigint-over-int
    key_version integer NOT NULL,
    field_names text[] NOT NULL CHECK (cardinality(field_names) > 0),
    ciphertexts bytea[] NOT NULL CHECK (cardinality(ciphertexts) = cardinality(field_names)),
    nonces bytea[] NOT NULL CHECK (cardinality(nonces) = cardinality(field_names)),
    CONSTRAINT baukit_credentials_data_key FOREIGN KEY (ring, key_version)
        REFERENCES baukit_data_keys (ring, version) ON DELETE RESTRICT
);

CREATE INDEX IF NOT EXISTS baukit_credentials_data_key_idx
    ON baukit_credentials (ring, key_version, scope_id);
CREATE INDEX IF NOT EXISTS baukit_credentials_owner_idx ON baukit_credentials (owner_id);
