-- no-transaction
--
-- Copy after 0007_erasure_cancelled_job.sql.
--
-- An idempotency key belongs to the subject that sent it. 0009 drops the constraint that keeps a
-- key unique over all subjects.

-- sqlx sends the file as one query, and PostgreSQL runs a query with several
-- statements as one transaction block, where CONCURRENTLY fails. A SET in this
-- file would break it, so the file holds only the index. Its SHARE UPDATE
-- EXCLUSIVE lock does not queue reads or writes behind it.
-- squawk-ignore require-lock-timeout, require-statement-timeout
CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS erasure_operations_subject_key_idx
    ON erasure_operations (subject_hash, key_hash);
