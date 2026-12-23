//! A product or audit call ends the transaction it was lent and still returns `Ok`.
use super::*;

use baukit_audit::{AuditAction, AuditError, AuditEvents, TransactionalAuditEvents};
use baukit_config::Secret;
use baukit_erasure::{ErasureService, IdentityRetention, PostgresErasureStore};
use baukit_test::TraceCapture;
use fixture::{Deleter, End, Product};
use sqlx::PgConnection;
use std::sync::atomic::AtomicBool;

const EXPORTED_CATEGORIES: i64 = 3;
const ROLLED_BACK: [End; 3] = [
    End::DroppedBegin,
    End::Sql("ROLLBACK"),
    End::Sql("ROLLBACK; BEGIN"),
];

/// The names of the hooks that a warning blames.
fn blamed(capture: &TraceCapture) -> Vec<String> {
    capture
        .log_lines()
        .iter()
        .filter_map(|line| Some(line.get("hook")?.as_str()?.to_owned()))
        .collect()
}

async fn export_parts(f: &Fixture<Product>) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM data_subject_export_parts")
        .fetch_one(&f.pool)
        .await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_operation_is_not_accepted_when_the_lookup_ended_its_transaction() -> TestResult {
    for end in ROLLED_BACK {
        let f = Fixture::new(false).await?;
        let token = f.token("privacy", "data-subject.erase")?;
        let body = request_body(&["erase@example.invalid"]);
        f.product.end_on_call(1, end);
        f.assert_error(
            f.post_request(Some(&token), &["lent-lookup-key-01"], &body)?,
            500,
            "internal",
        )
        .await?;
        assert_eq!(f.operation_count().await?, 0);
        assert_eq!(f.job_count().await?, 0);

        let (status, accepted) = f.post(&token, "lent-lookup-key-01", body).await?;
        assert_eq!(status, StatusCode::ACCEPTED);
        let erased = f.run_until(accepted.operation_id).await?;
        assert_eq!(erased.status, OperationStatus::Completed);
        assert_eq!(f.subject_count().await?, 2);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_erasure_with_a_receipt_has_erased_when_the_product_ended_a_transaction() -> TestResult {
    for end in ROLLED_BACK.into_iter().chain([End::Sql("COMMIT")]) {
        let f = Fixture::new(false).await?;
        let token = f.token("privacy", "data-subject.erase")?;
        let (_, accepted) = f
            .post(
                &token,
                "lent-erasure-key-01",
                request_body(&["erase@example.invalid"]),
            )
            .await?;
        f.product.end_on_call(1, end);
        let erased = f.run_until(accepted.operation_id).await?;
        assert_eq!(erased.status, OperationStatus::Completed);
        assert!(erased.receipt.is_some());
        assert_eq!(
            f.subject_count().await?,
            2,
            "the receipt covers a stored row"
        );
        assert_eq!(f.product.erases.load(Ordering::SeqCst), 2);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_export_runs_again_when_the_product_ended_its_transaction() -> TestResult {
    for end in ROLLED_BACK {
        let f = Fixture::with_exports(|_| {}).await?;
        let token = f.token("privacy", "data-subject.export")?;
        let (_, accepted) =
            post_export(&f, &token, "lent-export-key-01", &["erase@example.invalid"]).await?;
        f.product.end_on_call(1, end);
        let capture = TraceCapture::install();
        let exported = f.run_until(accepted.operation_id).await?;
        assert_eq!(blamed(&capture), ["DataSubjectExportProduct::export"]);
        assert_eq!(exported.status, OperationStatus::Completed);
        assert_eq!(f.product.exports.load(Ordering::SeqCst), 2);
        assert_eq!(export_parts(&f).await?, EXPORTED_CATEGORIES);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_export_is_not_published_without_its_job_when_the_product_ended_its_transaction()
-> TestResult {
    for end in ROLLED_BACK {
        let f = Fixture::with_exports(|_| {}).await?;
        let token = f.token("privacy", "data-subject.export")?;
        let (_, accepted) =
            post_export(&f, &token, "lent-export-key-02", &["erase@example.invalid"]).await?;
        sqlx::raw_sql("CREATE FUNCTION reject_delete() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'delete rejected'; END; $$; CREATE TRIGGER reject_delete BEFORE DELETE ON job_outbox FOR EACH ROW EXECUTE FUNCTION reject_delete();").execute(&f.pool).await?;
        f.product.end_on_call(1, end);
        let capture = TraceCapture::install();
        let exported = f.run_until(accepted.operation_id).await?;
        assert_eq!(blamed(&capture), ["DataSubjectExportProduct::export"]);
        assert_eq!(exported.status, OperationStatus::Failed);
        assert_eq!(export_parts(&f).await?, 0);
    }
    Ok(())
}

/// Ends the transaction of its first entry.
struct EndingAudit {
    end: End,
    armed: AtomicBool,
}

impl AuditEvents for EndingAudit {
    async fn record(&self, _: AuditAction<'_>, _: Timestamp) -> Result<(), AuditError> {
        Ok(())
    }
}

impl TransactionalAuditEvents for EndingAudit {
    async fn record_in(
        &self,
        connection: &mut PgConnection,
        _: AuditAction<'_>,
        _: Timestamp,
    ) -> Result<(), AuditError> {
        if self.armed.swap(false, Ordering::SeqCst) {
            self.end.run(connection).await?;
        }
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_export_finishes_when_the_audit_sink_ended_a_transaction() -> TestResult {
    for end in ROLLED_BACK {
        let f = Fixture::with_exports(|_| {}).await?;
        let token = f.token("privacy", "data-subject.export")?;
        let (_, accepted) =
            post_export(&f, &token, "lent-export-key-03", &["erase@example.invalid"]).await?;
        let erasure = ErasureService::new(
            PostgresErasureStore::new(f.pool.clone(), f.hash_keys.clone()),
            IdentityRetention::<Deleter>::Retain,
        )?
        .with_audit_events(EndingAudit {
            end,
            armed: AtomicBool::new(true),
        });
        let config = DataSubjectConfig::new(
            Service {
                name: "fixture".into(),
                version: "1.0.0".into(),
            },
            ["privacy".into()].into_iter().collect(),
            vec![IdentifierType::Email],
            ReceiptSigner::from_pkcs8_der(fixture::SIGNING_KEY)?,
            Secret::new("fixture-operation-key-with-at-least-32-bytes".into()),
            erasure,
        )
        .with_export(Arc::<Product>::clone(&f.product));
        let store = PostgresDataSubjectStore::new(f.pool.clone(), config)?;
        let handler = DataSubjectHandler::new(store, Arc::<Product>::clone(&f.product));
        let capture = TraceCapture::install();
        f.run_handler_until(Arc::new(handler), || async {
            Ok(f.job_count().await? == 0)
        })
        .await?;
        assert_eq!(blamed(&capture), ["TransactionalAuditEvents::record_in"]);
        let status: String =
            sqlx::query_scalar("SELECT status FROM data_subject_operations WHERE id = $1")
                .bind(accepted.operation_id)
                .fetch_one(&f.pool)
                .await?;
        assert_eq!(status, "completed", "the job is gone");
        assert_eq!(export_parts(&f).await?, EXPORTED_CATEGORIES);
    }
    Ok(())
}
