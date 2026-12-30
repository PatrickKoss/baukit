//! The worker logs the cause behind each code it returns, once and without values.
use super::*;

use baukit_jobs::{
    ClaimedJob, JobCancellation, JobError, JobHandler as _, JobLease, JobStore as _, NewJob,
};
use baukit_test::{TraceCapture, assert_failure_logged_once};
use fixture::Product;

const VALUE: &str = "a private note";
const WORKER: &str = "worker";
const LEASE: Duration = Duration::from_secs(60);
const REJECT: &str = "CREATE FUNCTION reject() RETURNS trigger LANGUAGE plpgsql AS \
    $$ BEGIN PERFORM 'a private note'::text::uuid; RETURN NULL; END $$;";

async fn claim(f: &Fixture, job_type: &str) -> Result<ClaimedJob, Box<dyn Error>> {
    let claimed = PostgresJobStore::new(f.pool.clone())
        .claim(WORKER, &[job_type], Timestamp::now(), LEASE)
        .await?;
    Ok(claimed.ok_or("no job to claim")?)
}

async fn attempt(f: &Fixture, job: &ClaimedJob) -> Result<(), JobError> {
    let handler = DataSubjectHandler::new(f.store.clone(), Arc::<Product>::clone(&f.product));
    let cancellation = JobCancellation::detached(JobLease::of(job, WORKER));
    handler.handle(job, cancellation).await
}

/// The first table fails below the erasure store, the second in a query of this crate.
#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_failed_erasure_logs_its_cause_once_and_no_value_of_a_row() -> TestResult {
    for trigger in [
        "CREATE TRIGGER reject BEFORE INSERT ON erasure_fences FOR EACH ROW EXECUTE FUNCTION reject()",
        "CREATE TRIGGER reject BEFORE DELETE ON product_subjects FOR EACH ROW EXECUTE FUNCTION reject()",
    ] {
        let f = Fixture::new(false).await?;
        let token = f.token("privacy", "data-subject.erase")?;
        let body = request_body(&["erase@example.invalid"]);
        f.post(&token, "worker-log-key-01", body).await?;
        let job = claim(&f, ERASURE_JOB_TYPE).await?;
        sqlx::raw_sql(REJECT).execute(&f.pool).await?;
        sqlx::raw_sql(trigger).execute(&f.pool).await?;
        let capture = TraceCapture::install();

        let handled = attempt(&f, &job).await;

        assert!(handled.is_err_and(|error| error.to_string() == "execution_unavailable"));
        assert_failure_logged_once(&capture, VALUE);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_unreadable_payload_logs_the_kind_of_the_error_and_no_value() -> TestResult {
    let f = Fixture::new(false).await?;
    let jobs = PostgresJobStore::new(f.pool.clone());
    for (job_type, code) in [
        (ERASURE_JOB_TYPE, "invalid_execution_payload"),
        (FINALIZATION_JOB_TYPE, "invalid_finalization_payload"),
    ] {
        jobs.enqueue(NewJob::new(job_type, json!({"operationId": VALUE}), 1))
            .await?;
        let job = claim(&f, job_type).await?;
        let capture = TraceCapture::install();

        let handled = attempt(&f, &job).await;

        assert!(handled.is_err_and(|error| error.to_string() == code));
        let lines = capture.log_lines();
        assert_eq!(lines.len(), 1, "{lines:#?}");
        let line = lines[0].to_string();
        assert!(line.contains("does not match the expected type"), "{line}");
        assert!(!line.contains(VALUE), "{line}");
    }
    Ok(())
}
