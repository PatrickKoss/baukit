-- Copy after 0008_erasure_subject_key_index.sql and apply it before the binaries that look a key up
-- by its subject. While the constraint exists, their insert of a key that another subject used fails.
--
-- The binaries of the release before keep working. They still refuse a key of another subject.

SET lock_timeout = '5s';
SET statement_timeout = '1min';

-- The unique index of 0008_erasure_subject_key_index.sql keeps a key unique for its subject, and no
-- reader needs a key to be unique across subjects.
-- squawk-ignore ban-drop-constraint
ALTER TABLE erasure_operations DROP CONSTRAINT IF EXISTS erasure_operations_key_hash_key;
