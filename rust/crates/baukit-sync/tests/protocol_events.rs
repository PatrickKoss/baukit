#![cfg(test)]
//! Every SyncPull step exports one `baukit.protocol` span event with enum
//! states and counts, never an owner, client or row id.

use std::{error::Error, num::NonZeroU32, num::NonZeroUsize, path::PathBuf};

use baukit_sync::{
    pull::{PullCursor, PullWindow},
    purge::TombstoneTable,
    trace::{PullIsolation, RevisionWrite, SyncTrace, TracedRow},
};
use baukit_telemetry::testing::TraceCapture;
use jiff::{SignedDuration, Timestamp};
use sqlx::PgPool;
use tracing::Instrument as _;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

const LIMIT: NonZeroUsize = NonZeroUsize::new(50).expect("fifty is not zero");

const RECORDS: TombstoneTable = TombstoneTable::new(
    "product_records",
    "SELECT id, owner_id, revision FROM product_records
     WHERE deleted_at < $1
     ORDER BY deleted_at, id
     LIMIT $2
     FOR UPDATE SKIP LOCKED",
    "DELETE FROM product_records record USING UNNEST($1::uuid[], $2::uuid[]) AS purged (id, owner_id)
     WHERE record.id = purged.id AND record.owner_id = purged.owner_id",
);

#[tokio::test]
async fn product_steps_export_counts_and_never_ids() {
    let capture = TraceCapture::install();
    let trace = SyncTrace::disabled().for_client("device-secret");
    let owner = Uuid::now_v7();
    let row = |table, live| TracedRow {
        table,
        id: Uuid::now_v7(),
        live,
    };
    let window = PullWindow {
        hi: 2,
        after: PullCursor::START,
        horizon: 0,
    };
    async {
        trace.committed_write(owner, 1, &[row(0, true)]).await;
        trace
            .committed_write(owner, 2, &[row(0, true), row(1, true)])
            .await;
        let several = [
            RevisionWrite {
                revision: 3,
                rows: &[row(0, true)],
            },
            RevisionWrite {
                revision: 4,
                rows: &[row(1, false)],
            },
        ];
        trace.committed_writes(owner, &several).await;
        trace
            .table_read(owner, 1, LIMIT, &[(row(1, true), 2), (row(1, true), 2)])
            .await;
        trace
            .page_served(owner, &window, &window.drained_cursor(), false)
            .await;
        trace.pull_failed(owner).await;
        trace.erased(owner, 3).await;
    }
    .instrument(tracing::info_span!("steps"))
    .await;

    let expected = [
        event("writer", "WriteOne", &[]),
        event("writer", "WriteSameRev", &[]),
        event("writer", "WriteRevs", &[("revisions", "2")]),
        event(
            "client",
            "ReadTable",
            &[("limit", "50"), ("rows", "2"), ("table", "1")],
        ),
        event("client", "Finish", &[("more", "false")]),
        event("client", "Abort", &[]),
        event("eraser", "Erase", &[]),
    ];
    assert_eq!(capture.protocol_events(), expected);
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn pull_and_purge_steps_export_their_protocol_events() -> Result<(), TestError> {
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let fixture = baukit_test::start_postgres_with_migrations(migrations).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    let owner = Uuid::now_v7();
    seed(&pool, owner).await?;
    let capture = TraceCapture::install();
    let trace = SyncTrace::disabled();

    async {
        let mut transaction = pool.begin().await?;
        let window = trace
            .open_pull_window(
                &mut transaction,
                owner,
                PullCursor::START,
                None,
                PullIsolation::ReadCommitted,
            )
            .await;
        assert!(window.is_ok(), "{window:?}");
        transaction.rollback().await?;
        let limit = NonZeroU32::new(10).ok_or("ten is not zero")?;
        let cutoff = Timestamp::now().checked_add(SignedDuration::from_hours(1))?;
        let purged = trace
            .purge_tombstones(&pool, &[RECORDS], cutoff, limit)
            .await?;
        assert_eq!(purged.iter().map(|table| table.deleted).sum::<u64>(), 2);
        let mut transaction = pool.begin().await?;
        let window = trace
            .open_pull_window(
                &mut transaction,
                owner,
                PullCursor::after_revision(1),
                None,
                PullIsolation::RepeatableRead,
            )
            .await;
        assert!(window.is_err(), "a cursor below the horizon must resync");
        Ok::<_, TestError>(())
    }
    .instrument(tracing::info_span!("steps"))
    .await?;

    let expected = [
        event(
            "client",
            "Begin",
            &[("isolation", "RC"), ("resync", "false")],
        ),
        event("purger", "Purge", &[("count", "2")]),
        event(
            "client",
            "Begin",
            &[("isolation", "RR"), ("resync", "true")],
        ),
    ];
    assert_eq!(capture.protocol_events(), expected);
    pool.close().await;
    drop(fixture);
    Ok(())
}

async fn seed(pool: &PgPool, owner: Uuid) -> Result<(), TestError> {
    sqlx::query(
        "CREATE TABLE product_records (
            id UUID PRIMARY KEY,
            owner_id UUID NOT NULL,
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            deleted_at TIMESTAMPTZ,
            revision BIGINT NOT NULL
        )",
    )
    .execute(pool)
    .await?;
    sqlx::query("INSERT INTO sync_revisions (owner_id, last_revision) VALUES ($1, 3)")
        .bind(owner)
        .execute(pool)
        .await?;
    sqlx::query(
        "INSERT INTO product_records (id, owner_id, deleted_at, revision)
         VALUES ($1, $3, now(), 2), ($2, $3, now(), 3)",
    )
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .bind(owner)
    .execute(pool)
    .await?;
    Ok(())
}

fn event(node: &str, name: &str, otel: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut attributes = vec![
        ("protocol.event".to_owned(), name.to_owned()),
        ("protocol.model".to_owned(), "SyncPull".to_owned()),
        ("protocol.node".to_owned(), node.to_owned()),
    ];
    attributes.extend(
        otel.iter()
            .map(|(key, value)| (format!("protocol.{key}"), (*value).to_owned())),
    );
    attributes.sort();
    attributes
}
