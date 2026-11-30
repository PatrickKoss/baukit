-- Store the trace context of the span that enqueued a job.
--
-- NewJob captures `traceparent`, `tracestate` and `request_id` at enqueue, and
-- the runner links the job's `job {kind}` span to it. Copy this file after
-- 0008_baukit_jobs_running_key_index.sql.
--
-- The column is nullable with no default, so adding it does not rewrite the
-- table. Rows enqueued by older binaries keep NULL and run without a link.

SET lock_timeout = '5s';
SET statement_timeout = '1min';

ALTER TABLE job_outbox ADD COLUMN IF NOT EXISTS trace_context JSONB;
