SET lock_timeout = '5s';
SET statement_timeout = '1min';
CREATE OR REPLACE TRIGGER erasure_job_failed AFTER UPDATE OF status ON job_outbox
    FOR EACH ROW EXECUTE FUNCTION erasure_job_failed();
