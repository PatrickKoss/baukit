-- Count the claims of a job, so that every lease has its own number.
--
-- A claim adds one, and no other statement writes the column. `attempts` goes
-- down when a release gives an attempt back and starts at zero after a requeue,
-- so the store compares `claims` in every write that needs a lease. Copy this
-- file after 0010_baukit_jobs_trace_seq.sql and apply it before the first worker
-- of this version starts.
--
-- A constant default does not rewrite the table.

SET lock_timeout = '5s';
SET statement_timeout = '1min';

ALTER TABLE job_outbox ADD COLUMN IF NOT EXISTS claims BIGINT NOT NULL DEFAULT 0;
