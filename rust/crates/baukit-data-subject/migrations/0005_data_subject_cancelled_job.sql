-- A cancelled job ends its operation, as a failed one does. Before, the operation stayed pending for ever: nothing
-- purged it, and a repeated request got it back. The job keeps the status cancelled and loses its subjects.
-- The rest of the function is that of 0004_data_subject_expired_attempt.sql.

SET lock_timeout = '5s';
SET statement_timeout = '1min';

CREATE OR REPLACE FUNCTION data_subject_job_failed() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    operation UUID;
BEGIN
    IF NEW.job_type NOT IN ('data-subject.erasure', 'data-subject.export', 'data-subject.finalize')
        OR NEW.status NOT IN ('failed', 'cancelled') THEN
        RETURN NEW;
    END IF;
    IF NEW.payload->>'operationId' ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' THEN
        operation = (NEW.payload->>'operationId')::uuid;
    END IF;
    IF OLD.status = 'running' AND OLD.locked_until <= NEW.updated_at THEN
        PERFORM 1 FROM data_subject_operations
        WHERE id = operation AND status = 'pending'
        FOR UPDATE SKIP LOCKED;
        IF NOT FOUND AND EXISTS (
            SELECT 1 FROM data_subject_operations WHERE id = operation AND status = 'pending'
        ) THEN
            RETURN NULL;
        END IF;
    END IF;
    UPDATE data_subject_operations
    SET status = 'failed', completed_at = now(),
        error_code = 'data_subject_operation_failed', receipt = NULL
    WHERE id = operation AND status = 'pending';
    NEW.payload = jsonb_build_object('operationId', NEW.payload->>'operationId');
    RETURN NEW;
END;
$$;

UPDATE job_outbox
SET payload = jsonb_build_object('operationId', payload->>'operationId')
WHERE job_type IN ('data-subject.erasure', 'data-subject.export', 'data-subject.finalize')
    AND status = 'cancelled';

UPDATE data_subject_operations AS operation
SET status = 'failed', completed_at = now(),
    error_code = 'data_subject_operation_failed', receipt = NULL
WHERE operation.status = 'pending'
    AND NOT EXISTS (
        SELECT 1 FROM job_outbox AS job
        WHERE job.job_type IN ('data-subject.erasure', 'data-subject.export', 'data-subject.finalize')
            AND job.idempotency_key = operation.id::text
            AND job.status IN ('pending', 'running')
    );
