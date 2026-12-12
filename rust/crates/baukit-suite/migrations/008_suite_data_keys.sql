-- Copy after 007_suite_validate_link_checks.sql and after 0001_baukit_data_keys.sql of
-- baukit-credential-vault.
--
-- *_ring and *_key_version name the managed data key that sealed the matching ciphertext. The
-- migration deletes the links and link requests that the configured key ring sealed, because no
-- managed key opens them. Their users connect the products again.
--
-- The constraints start NOT VALID. 009 validates them without blocking writes, and 010 to 012
-- create the indexes.

SET lock_timeout = '5s';
SET statement_timeout = '1min';

ALTER TABLE suite_links ADD COLUMN IF NOT EXISTS secret_ring text;
ALTER TABLE suite_link_requests ADD COLUMN IF NOT EXISTS verifier_ring text;
ALTER TABLE suite_link_requests ADD COLUMN IF NOT EXISTS secret_ring text;

DELETE FROM suite_link_requests WHERE verifier_ring IS NULL;
DELETE FROM suite_links WHERE secret_ring IS NULL;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'suite_links_sealed_secret' AND conrelid = 'suite_links'::regclass
    ) THEN
        ALTER TABLE suite_links
            ADD CONSTRAINT suite_links_sealed_secret
            CHECK (num_nulls(secret_ring, secret_record_id) = 0) NOT VALID;
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'suite_links_secret_data_key' AND conrelid = 'suite_links'::regclass
    ) THEN
        ALTER TABLE suite_links
            ADD CONSTRAINT suite_links_secret_data_key
            FOREIGN KEY (secret_ring, secret_key_version)
            REFERENCES baukit_data_keys (ring, version) ON DELETE RESTRICT NOT VALID;
    END IF;
END
$$;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'suite_link_requests_sealed_secrets'
          AND conrelid = 'suite_link_requests'::regclass
    ) THEN
        ALTER TABLE suite_link_requests
            ADD CONSTRAINT suite_link_requests_sealed_secrets CHECK (
                num_nulls(verifier_ring, verifier_record_id) = 0
                AND num_nulls(
                    initiator_link_id, secret_ring, secret_ciphertext, secret_nonce,
                    secret_key_version, secret_record_id
                ) IN (0, 6)
            ) NOT VALID;
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'suite_link_requests_verifier_data_key'
          AND conrelid = 'suite_link_requests'::regclass
    ) THEN
        ALTER TABLE suite_link_requests
            ADD CONSTRAINT suite_link_requests_verifier_data_key
            FOREIGN KEY (verifier_ring, verifier_key_version)
            REFERENCES baukit_data_keys (ring, version) ON DELETE RESTRICT NOT VALID;
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'suite_link_requests_secret_data_key'
          AND conrelid = 'suite_link_requests'::regclass
    ) THEN
        ALTER TABLE suite_link_requests
            ADD CONSTRAINT suite_link_requests_secret_data_key
            FOREIGN KEY (secret_ring, secret_key_version)
            REFERENCES baukit_data_keys (ring, version) ON DELETE RESTRICT NOT VALID;
    END IF;
END
$$;
