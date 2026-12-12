SET lock_timeout = '5s';
SET statement_timeout = '1min';
CREATE OR REPLACE FUNCTION erasure_job_failed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.job_type = 'identity.account.delete'
        AND NEW.payload->>'operationId' ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' THEN
        IF NEW.status = 'failed' THEN
            UPDATE erasure_operations SET state = 'failed',
                response = jsonb_build_object('status', 'failed', 'operationId', id)
            WHERE id = (NEW.payload->>'operationId')::uuid AND state <> 'completed';
        ELSIF OLD.status = 'failed' AND NEW.status = 'pending' THEN
            UPDATE erasure_operations SET state = 'pending',
                response = jsonb_build_object('status', 'pending', 'operationId', id)
            WHERE id = (NEW.payload->>'operationId')::uuid AND state = 'failed';
        END IF;
    END IF;
    RETURN NEW;
END;
$$;

UPDATE erasure_operations AS operation SET state = 'pending',
    response = jsonb_build_object('status', 'pending', 'operationId', operation.id)
FROM job_outbox AS job
WHERE operation.state = 'failed'
    AND job.job_type = 'identity.account.delete'
    AND job.status IN ('pending', 'running')
    AND lower(job.payload->>'operationId') = operation.id::text;
