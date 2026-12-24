//! An operation whose job somebody cancelled.
use super::*;

use baukit_jobs::{JobLease, JobStore as _};
use fixture::Product;

const LEASE: Duration = Duration::from_secs(60);
const SUBJECT: &str = "erase@example.invalid";
const LAST_PART: &str = "1";

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_cancelled_export_ends_as_failed_and_a_new_request_exports() -> TestResult {
    let f = Fixture::with_exports(|_| {}).await?;
    let token = f.token("privacy", "data-subject.export")?;
    let (_, accepted) = post_export(&f, &token, "cancelled-export-01", &[SUBJECT]).await?;
    cancel(&f, EXPORT_JOB_TYPE, accepted.operation_id).await?;

    let (_, repeated) = post_export(&f, &token, "cancelled-export-01", &[SUBJECT]).await?;
    assert_eq!(repeated.operation_id, accepted.operation_id);
    assert_failed(&f, OperationKind::Export, accepted.operation_id).await?;
    assert_eq!(
        ended_job(&f, accepted.operation_id).await?,
        (
            "cancelled".to_owned(),
            without_subjects(accepted.operation_id)
        )
    );

    let (status, next) = post_export(&f, &token, "cancelled-export-02", &[SUBJECT]).await?;
    assert_eq!(status, StatusCode::ACCEPTED);
    f.run_until_settled(&[next.operation_id]).await?;
    let part = part_request(&f, Some(&token), next.operation_id, LAST_PART)?;
    assert_eq!(
        f.router.clone().oneshot(part).await?.status(),
        StatusCode::OK
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_export_cancelled_while_it_runs_ends_as_failed() -> TestResult {
    let f = Fixture::with_exports(|_| {}).await?;
    let jobs = PostgresJobStore::new(f.pool.clone());
    let token = f.token("privacy", "data-subject.export")?;
    let (_, accepted) = post_export(&f, &token, "cancelled-export-03", &[SUBJECT]).await?;
    let now = Timestamp::now();
    let job = jobs
        .claim("worker-a", &[EXPORT_JOB_TYPE], now, LEASE)
        .await?
        .ok_or("no job to claim")?;
    cancel(&f, EXPORT_JOB_TYPE, accepted.operation_id).await?;
    assert!(jobs.cancel(&JobLease::of(&job, "worker-a"), now).await?);

    assert_failed(&f, OperationKind::Export, accepted.operation_id).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_cancelled_erasure_ends_as_failed_before_and_after_its_local_part() -> TestResult {
    let f = Fixture::new(true).await?;
    let token = f.token("privacy", "data-subject.erase")?;
    let (_, waiting) = f
        .post(
            &token,
            "cancelled-erasure-01",
            request_body(&["other@example.invalid"]),
        )
        .await?;
    cancel(&f, ERASURE_JOB_TYPE, waiting.operation_id).await?;
    assert_failed(&f, OperationKind::Erasure, waiting.operation_id).await?;
    assert_eq!(f.product.erases.load(Ordering::SeqCst), 0);

    let (_, started) = f
        .post(&token, "cancelled-erasure-02", request_body(&[SUBJECT]))
        .await?;
    f.run_local_erasure(started.operation_id).await?;
    cancel(&f, FINALIZATION_JOB_TYPE, started.operation_id).await?;
    assert_failed(&f, OperationKind::Erasure, started.operation_id).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_migration_fails_operations_that_a_cancelled_job_left_pending() -> TestResult {
    let f = Fixture::with_exports(|_| {}).await?;
    sqlx::raw_sql(POSTGRES_EXPIRED_ATTEMPT_MIGRATION_SQL)
        .execute(&f.pool)
        .await?;
    let token = f.token("privacy", "data-subject.export")?;
    let mut operations = Vec::new();
    for key in [
        "stuck-export-key-01",
        "stuck-export-key-02",
        "live-export-key-01",
    ] {
        let (_, accepted) = post_export(&f, &token, key, &[SUBJECT]).await?;
        operations.push(accepted.operation_id);
    }
    let [cancelled, without_job, live] = operations[..] else {
        return Err("three operations".into());
    };
    cancel(&f, EXPORT_JOB_TYPE, cancelled).await?;
    sqlx::query("DELETE FROM job_outbox WHERE idempotency_key = $1")
        .bind(without_job.to_string())
        .execute(&f.pool)
        .await?;

    sqlx::raw_sql(POSTGRES_CANCELLED_JOB_MIGRATION_SQL)
        .execute(&f.pool)
        .await?;

    assert_failed(&f, OperationKind::Export, cancelled).await?;
    assert_failed(&f, OperationKind::Export, without_job).await?;
    assert_eq!(
        ended_job(&f, cancelled).await?.1,
        without_subjects(cancelled)
    );
    f.run_until_settled(&[live]).await?;
    let live = f
        .store
        .status("privacy", OperationKind::Export, live)
        .await?;
    assert_eq!(
        live.ok_or("no operation")?.status,
        OperationStatus::Completed
    );
    Ok(())
}

/// Cancels the way a product or an operator does.
async fn cancel<X: DataSubjectExportProduct>(f: &Fixture<X>, kind: &str, id: Uuid) -> TestResult {
    let mut transaction = f.pool.begin().await?;
    let outcome = PostgresJobStore::new(f.pool.clone())
        .request_cancellation_by_key_in_transaction(
            &mut transaction,
            kind,
            &id.to_string(),
            Timestamp::now(),
        )
        .await?;
    transaction.commit().await?;
    assert_eq!(
        outcome.cancelled_pending + outcome.cancellation_requested_running,
        1
    );
    Ok(())
}

async fn assert_failed<X: DataSubjectExportProduct>(
    f: &Fixture<X>,
    kind: OperationKind,
    id: Uuid,
) -> TestResult {
    let operation = f.store.status("privacy", kind, id).await?;
    let operation = operation.ok_or("no operation")?;
    assert_eq!(operation.status, OperationStatus::Failed);
    Ok(())
}

async fn ended_job(f: &Fixture<Product>, id: Uuid) -> Result<(String, Value), sqlx::Error> {
    sqlx::query_as("SELECT status, payload FROM job_outbox WHERE idempotency_key = $1")
        .bind(id.to_string())
        .fetch_one(&f.pool)
        .await
}

fn without_subjects(id: Uuid) -> Value {
    json!({"operationId": id})
}
