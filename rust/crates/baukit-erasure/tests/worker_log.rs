#![cfg(test)]
//! The identity worker and the inline attempt log the cause behind each failure.
use baukit_erasure::{
    ErasureState, IDENTITY_DELETE_JOB_TYPE, IdentityDeletionError, PostgresErasureStore,
};
use baukit_jobs::{
    ClaimedJob, JobCancellation, JobError, JobHandler as _, JobLease, JobStore as _,
};
use baukit_test::TraceCapture;
use sqlx::PgPool;

use crate::operator_requeue::{DELETED, Erasure, LEASE, TestError, WORKER};
use crate::postgres_database::database;
use crate::postgres_fixture::{Product, fixture};

const VALUE: &str = "a private note";
const REJECT: &str = "CREATE FUNCTION reject() RETURNS trigger LANGUAGE plpgsql AS \
    $$ BEGIN PERFORM 'a private note'::text::uuid; RETURN NULL; END $$;";

/// An erasure whose provider now deletes the account, with its claimed job.
pub(crate) async fn claimed() -> Result<
    (
        impl Sized,
        PgPool,
        Erasure<PostgresErasureStore>,
        ClaimedJob,
    ),
    TestError,
> {
    let (container, pool, store) = database().await?;
    let erasure = Erasure::pending(store).await?;
    erasure.provider.answers(DELETED);
    let job = erasure
        .jobs
        .claim(WORKER, &[IDENTITY_DELETE_JOB_TYPE], erasure.now, LEASE)
        .await?
        .ok_or("no identity job to claim")?;
    Ok((container, pool, erasure, job))
}

async fn attempt(
    erasure: &Erasure<PostgresErasureStore>,
    job: &ClaimedJob,
) -> Result<(), JobError> {
    let cancellation = JobCancellation::detached(JobLease::of(job, WORKER));
    erasure.handler.handle(job, cancellation).await
}

/// The lines with a cause. A failed attempt also counts its step in a line of its own.
fn causes(capture: &TraceCapture, cause: &str) -> usize {
    let lines = capture.log_lines();
    assert!(
        lines.iter().all(|line| !line.to_string().contains(VALUE)),
        "a line repeats the value: {lines:#?}"
    );
    lines
        .iter()
        .filter(|line| line.to_string().contains(cause))
        .count()
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_failed_write_logs_its_cause_once_and_no_value_of_a_row() -> Result<(), TestError> {
    for (code, trigger) in [
        (
            "job_store_unavailable",
            "CREATE TRIGGER reject BEFORE UPDATE ON job_outbox FOR EACH ROW EXECUTE FUNCTION reject()",
        ),
        (
            "receipt_unavailable",
            "CREATE TRIGGER reject BEFORE UPDATE ON erasure_operations FOR EACH ROW EXECUTE FUNCTION reject()",
        ),
        (
            "job_cleanup_unavailable",
            "CREATE TRIGGER reject BEFORE DELETE ON job_outbox FOR EACH ROW EXECUTE FUNCTION reject()",
        ),
        (
            "commit_failed",
            "CREATE CONSTRAINT TRIGGER reject AFTER UPDATE ON erasure_operations DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION reject()",
        ),
    ] {
        let (_container, pool, erasure, job) = claimed().await?;
        sqlx::raw_sql(REJECT).execute(&pool).await?;
        sqlx::raw_sql(trigger).execute(&pool).await?;
        let capture = TraceCapture::install();

        let handled = attempt(&erasure, &job).await;

        assert!(
            handled.is_err_and(|error| error.to_string() == code),
            "{code}"
        );
        assert_eq!(causes(&capture, "SQLSTATE 22P02"), 1, "{code}");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_unreachable_database_logs_its_cause_once() -> Result<(), TestError> {
    let (_container, pool, erasure, job) = claimed().await?;
    pool.close().await;
    let capture = TraceCapture::install();

    assert!(attempt(&erasure, &job).await.is_err());

    assert_eq!(causes(&capture, "closed pool"), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_unreadable_payload_logs_the_kind_of_the_error_and_no_value() -> Result<(), TestError> {
    let (_container, _pool, erasure, mut job) = claimed().await?;
    job.payload = serde_json::json!({"operationId": VALUE});
    let capture = TraceCapture::install();

    assert!(attempt(&erasure, &job).await.is_err());

    assert_eq!(causes(&capture, "does not match the expected type"), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_failed_inline_attempt_logs_its_cause_once_and_no_value_of_a_row()
-> Result<(), Box<dyn std::error::Error>> {
    for (message, answer, trigger) in [
        (
            "inline identity job release failed",
            Err(IdentityDeletionError::Retryable),
            "CREATE TRIGGER reject BEFORE UPDATE ON job_outbox FOR EACH ROW EXECUTE FUNCTION reject()",
        ),
        (
            "inline erasure reconciliation failed",
            Ok(()),
            "CREATE TRIGGER reject BEFORE UPDATE ON erasure_operations FOR EACH ROW EXECUTE FUNCTION reject()",
        ),
    ] {
        let (_container, pool, _store, provider, service) = fixture().await?;
        sqlx::raw_sql(REJECT).execute(&pool).await?;
        sqlx::raw_sql(trigger).execute(&pool).await?;
        provider.push_outcome(answer);
        let capture = TraceCapture::install();

        let outcome = service
            .erase("alice", None, "inline-cause-00001", &Product)
            .await?;

        assert_eq!(outcome.status, ErasureState::Pending, "{message}");
        assert_eq!(causes(&capture, "SQLSTATE 22P02"), 1, "{message}");
        assert_eq!(causes(&capture, message), 1, "{message}");
    }
    Ok(())
}
