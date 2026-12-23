-- Copy after 0008_erasure_subject_key_index.sql and apply it before the binaries that look a key up
-- by its subject. While the constraint exists, their insert of a key that another subject used fails.
--
-- The binaries of the release before keep working. They still refuse a key of another subject.

SET lock_timeout = '5s';
SET statement_timeout = '1min';

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_index
        WHERE indexrelid = to_regclass('erasure_operations_subject_key_idx')
          AND indrelid = 'erasure_operations'::regclass
          AND indisvalid
    ) THEN
        RAISE EXCEPTION 'the unique index erasure_operations_subject_key_idx is missing or invalid'
            USING HINT = 'Run DROP INDEX CONCURRENTLY IF EXISTS erasure_operations_subject_key_idx, then 0028_identity_erasure_subject_key_index.sql again, then this migration.';
    END IF;
END
$$;

-- The unique index of 0008_erasure_subject_key_index.sql keeps a key unique for its subject, and no
-- reader needs a key to be unique across subjects.
-- squawk-ignore ban-drop-constraint
ALTER TABLE erasure_operations DROP CONSTRAINT IF EXISTS erasure_operations_key_hash_key;
