-- Copy after 0004_erasure_operation_requeue.sql and after 0001_baukit_data_keys.sql of
-- baukit-credential-vault.
--
-- Each fence and operation names the managed key that hashed it, and no key goes while a row names
-- it. The ring cannot recompute a hash of the configured secret, so a fence from before would stop
-- blocking without a sign. The migration fails instead while either table holds such a row.
--
-- The tables hold no row when the statements below that scan or index them first run. A second run
-- finds everything in place.

SET lock_timeout = '5s';
SET statement_timeout = '1min';

ALTER TABLE erasure_operations ADD COLUMN IF NOT EXISTS ring text;
-- The type of baukit_data_keys.version.
-- squawk-ignore prefer-bigint-over-int
ALTER TABLE erasure_operations ADD COLUMN IF NOT EXISTS key_version integer;
ALTER TABLE erasure_fences ADD COLUMN IF NOT EXISTS ring text;
-- The type of baukit_data_keys.version.
-- squawk-ignore prefer-bigint-over-int
ALTER TABLE erasure_fences ADD COLUMN IF NOT EXISTS key_version integer;

DO $$
BEGIN
    IF EXISTS (SELECT FROM erasure_fences WHERE ring IS NULL)
        OR EXISTS (SELECT FROM erasure_operations WHERE ring IS NULL) THEN
        RAISE EXCEPTION 'erasure fences or operations were hashed with the configured secret'
            USING HINT = 'Recreate the database with its accounts. See docs/migrations/managed-data-keys.md.';
    END IF;
END
$$;

-- squawk-ignore adding-not-nullable-field
ALTER TABLE erasure_operations ALTER COLUMN ring SET NOT NULL;
-- squawk-ignore adding-not-nullable-field
ALTER TABLE erasure_operations ALTER COLUMN key_version SET NOT NULL;
-- squawk-ignore adding-not-nullable-field
ALTER TABLE erasure_fences ALTER COLUMN ring SET NOT NULL;
-- squawk-ignore adding-not-nullable-field
ALTER TABLE erasure_fences ALTER COLUMN key_version SET NOT NULL;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'erasure_operations_hash_key'
          AND conrelid = 'erasure_operations'::regclass
    ) THEN
        ALTER TABLE erasure_operations
            ADD CONSTRAINT erasure_operations_hash_ring CHECK (ring = 'erasure_hashes'),
            ADD CONSTRAINT erasure_operations_hash_key FOREIGN KEY (ring, key_version)
                REFERENCES baukit_data_keys (ring, version) ON DELETE RESTRICT;
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'erasure_fences_hash_key'
          AND conrelid = 'erasure_fences'::regclass
    ) THEN
        ALTER TABLE erasure_fences
            ADD CONSTRAINT erasure_fences_hash_ring CHECK (ring = 'erasure_hashes'),
            ADD CONSTRAINT erasure_fences_hash_key FOREIGN KEY (ring, key_version)
                REFERENCES baukit_data_keys (ring, version) ON DELETE RESTRICT;
    END IF;
END
$$;

-- squawk-ignore require-concurrent-index-creation
CREATE INDEX IF NOT EXISTS erasure_operations_hash_key_idx
    ON erasure_operations (ring, key_version);
-- squawk-ignore require-concurrent-index-creation
CREATE INDEX IF NOT EXISTS erasure_fences_hash_key_idx
    ON erasure_fences (ring, key_version);
