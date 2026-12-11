#![cfg(test)]
//! Every ErasureSaga step exports one `baukit.protocol` span event with the
//! provider's answer and the saga state, never the subject.
#[path = "support/postgres_fixture.rs"]
mod postgres_fixture;

use std::{error::Error, sync::Arc, time::Duration};

use baukit_erasure::{
    ErasureState, IdentityDeletionError, IdentityDeletionHandler, PostgresErasureStore,
};
use baukit_jobs::{PostgresJobStore, WorkerConfig, WorkerRunner};
use baukit_runtime::ShutdownToken;
use baukit_telemetry::testing::TraceCapture;
use baukit_test::FakeIdentityAccountDeleter;
use postgres_fixture::{Product, count, fixture};
use tracing::Instrument as _;

const SUBJECT: &str = "subject-secret";

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn every_saga_step_exports_its_protocol_event() -> Result<(), Box<dyn Error>> {
    let (_container, pool, store, fake, service) = fixture().await?;
    let capture = TraceCapture::install();
    fake.push_outcome(Err(IdentityDeletionError::Retryable));
    let pending = service
        .erase(SUBJECT, None, "protocol-event-key-01", &Product)
        .instrument(tracing::info_span!("erase"))
        .await?;
    assert_eq!(pending.status, ErasureState::Pending);
    work_until_completed(&store, fake, pending.operation_id).await?;
    assert_eq!(count(&pool, "job_outbox").await?, 0);
    async {
        let mut transaction = pool.begin().await?;
        let rejected = store.guard_subject(&mut transaction, SUBJECT, None).await;
        assert!(rejected.is_err(), "the erased subject is fenced");
        Ok::<_, sqlx::Error>(())
    }
    .instrument(tracing::info_span!("request"))
    .await?;

    let saga: Vec<_> = capture
        .protocol_events()
        .into_iter()
        .filter(|event| event.contains(&model()))
        .collect();
    let expected = [
        event("erase", "EraseLock", &[]),
        event("erase", "EraseProduct", &[]),
        event(
            "erase",
            "EraseCommit",
            &[("job", "pending"), ("op", "pending")],
        ),
        event(
            "inline",
            "Inline",
            &[
                ("answer", "retryable"),
                ("job", "pending"),
                ("op", "pending"),
            ],
        ),
        event("worker", "Claim", &[("attempts", "1")]),
        event(
            "worker",
            "WorkerDelete",
            &[("answer", "ok"), ("job", "done"), ("op", "completed")],
        ),
        event("request", "RequestRejected", &[]),
    ];
    assert_eq!(saga, expected);
    assert!(
        capture
            .protocol_events()
            .iter()
            .flatten()
            .all(|(_, value)| !value.contains(SUBJECT)),
        "no protocol event carries the subject"
    );
    Ok(())
}

async fn work_until_completed(
    store: &PostgresErasureStore,
    fake: Arc<FakeIdentityAccountDeleter>,
    operation: uuid::Uuid,
) -> Result<(), Box<dyn Error>> {
    let runner = WorkerRunner::new(
        Arc::new(PostgresJobStore::new(store.pool().clone())),
        Arc::new(IdentityDeletionHandler::new(
            store.clone(),
            "test".into(),
            fake,
        )),
        WorkerConfig {
            poll_interval: Duration::from_millis(10),
            ..WorkerConfig::default()
        },
    )?;
    let shutdown = ShutdownToken::new(Duration::from_secs(1));
    let worker = tokio::spawn(runner.run(shutdown.clone()));
    let completed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let receipt = store.status(SUBJECT, operation).await?;
            if receipt.is_some_and(|receipt| receipt.status == ErasureState::Completed) {
                break Ok::<_, baukit_erasure::ErasureError>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    shutdown.trigger();
    worker.await??;
    completed??;
    Ok(())
}

fn model() -> (String, String) {
    ("protocol.model".to_owned(), "ErasureSaga".to_owned())
}

fn event(node: &str, name: &str, otel: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut attributes = vec![
        ("protocol.event".to_owned(), name.to_owned()),
        model(),
        ("protocol.node".to_owned(), node.to_owned()),
    ];
    attributes.extend(
        otel.iter()
            .map(|(key, value)| (format!("protocol.{key}"), (*value).to_owned())),
    );
    attributes.sort();
    attributes
}
