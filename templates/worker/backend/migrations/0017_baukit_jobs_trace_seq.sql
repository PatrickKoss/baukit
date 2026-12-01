-- Sequence for TLA+ trace validation (models/JobLease).
--
-- A build with the trace-validation feature returns nextval('baukit_trace_seq')
-- from every statement that emits a trace event, so events from several
-- processes merge in the order PostgreSQL committed them. Builds without the
-- feature never read it. Copy this file after 0009_baukit_jobs_trace_context.sql.

SET lock_timeout = '5s';
SET statement_timeout = '1min';

CREATE SEQUENCE IF NOT EXISTS baukit_trace_seq;
