//! Workers whose clock is behind the clock of PostgreSQL.
use super::*;

const DATABASE_AHEAD_SECONDS: f64 = 60.0;

/// Moves the start of the operation ahead of the worker's clock and runs its only attempt.
async fn run_behind_database<X: DataSubjectExportProduct>(
    f: &Fixture<X>,
    id: Uuid,
) -> Result<OperationResource, Box<dyn Error>> {
    sqlx::query(
        "UPDATE data_subject_operations SET created_at = now() + make_interval(secs => $2) WHERE id = $1",
    )
    .bind(id)
    .bind(DATABASE_AHEAD_SECONDS)
    .execute(&f.pool)
    .await?;
    sqlx::query("UPDATE job_outbox SET max_attempts = 1")
        .execute(&f.pool)
        .await?;
    f.run_until(id).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_erasure_ends_when_it_started_if_the_worker_clock_is_behind() -> TestResult {
    let f = Fixture::new(false).await?;
    let token = f.token("privacy", "data-subject.erase")?;
    let (_, accepted) = f
        .post(
            &token,
            "behind-erasure-key-01",
            request_body(&["erase@example.invalid"]),
        )
        .await?;
    let erased = run_behind_database(&f, accepted.operation_id).await?;
    assert_eq!(erased.status, OperationStatus::Completed);
    assert_eq!(erased.completed_at, Some(erased.created_at));
    assert!(erased.receipt.is_some());
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_export_ends_when_it_started_if_the_worker_clock_is_behind() -> TestResult {
    let f = Fixture::with_exports(|_| {}).await?;
    let token = f.token("privacy", "data-subject.export")?;
    let (_, accepted) = post_export(
        &f,
        &token,
        "behind-export-key-01",
        &["erase@example.invalid"],
    )
    .await?;
    let exported = run_behind_database(&f, accepted.operation_id).await?;
    assert_eq!(exported.status, OperationStatus::Completed);
    assert_eq!(exported.completed_at, Some(exported.created_at));
    assert!(exported.receipt.is_some());
    Ok(())
}
