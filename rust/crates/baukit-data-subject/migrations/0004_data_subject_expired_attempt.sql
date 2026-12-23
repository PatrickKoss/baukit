-- An attempt locks its operation first and its job last. A claim that ends an expired job has locked the job
-- already, so it must not wait for the operation: the attempt that holds it may be waiting for the job. The
-- claim then leaves the job as it is, and a later claim ends it.
-- A non-UUID operationId no longer aborts the job's failure update.

SET lock_timeout = '5s';
SET statement_timeout = '1min';

CREATE OR REPLACE FUNCTION data_subject_job_failed() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    operation UUID;
BEGIN
    IF NEW.job_type NOT IN ('data-subject.erasure', 'data-subject.export', 'data-subject.finalize')
        OR NEW.status <> 'failed' THEN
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
