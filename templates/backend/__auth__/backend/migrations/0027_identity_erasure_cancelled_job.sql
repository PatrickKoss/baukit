SET lock_timeout = '5s';
SET statement_timeout = '1min';
CREATE OR REPLACE FUNCTION erasure_job_cancelled() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.job_type = 'identity.account.delete'
        AND (NEW.status = 'cancelled'
            OR (NEW.status = 'pending' AND OLD.status = 'running' AND OLD.cancel_requested_at IS NOT NULL)) THEN
        NEW.status = 'failed';
        NEW.failure_reason = 'permanent';
        NEW.last_error = 'identity deletion job cancelled';
    END IF;
    RETURN NEW;
END;
$$;

CREATE OR REPLACE TRIGGER erasure_job_cancelled BEFORE UPDATE OF status ON job_outbox
    FOR EACH ROW EXECUTE FUNCTION erasure_job_cancelled();

UPDATE job_outbox AS job SET status = 'failed',
    failure_reason = 'permanent',
    last_error = 'identity deletion job cancelled',
    updated_at = GREATEST(now(), job.created_at)
FROM erasure_operations AS operation
WHERE operation.state = 'pending'
    AND job.job_type = 'identity.account.delete'
    AND job.status = 'cancelled'
    AND lower(job.payload->>'operationId') = operation.id::text;

UPDATE erasure_operations AS operation SET state = 'failed',
    response = jsonb_build_object('status', 'failed', 'operationId', operation.id)
WHERE operation.state = 'pending'
    AND NOT EXISTS (
        SELECT 1 FROM job_outbox AS job
        WHERE job.job_type = 'identity.account.delete'
            AND job.status IN ('pending', 'running')
            AND lower(job.payload->>'operationId') = operation.id::text
    );
