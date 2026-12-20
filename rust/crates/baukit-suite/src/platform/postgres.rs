use super::inbox_trace::pre_read_outcome;
use super::*;
use baukit_core::maintenance::{PURGE_BATCH, PurgeBatch, Purges, cutoff};
use baukit_trace::{always, reachable};
use jiff_sqlx::ToSqlx;
use sqlx::{PgConnection, PgPool};

/// Copy into a forward product migration. No peer-link or jobs schema required.
pub const PLATFORM_MIGRATION_SQL: &str = include_str!("../../migrations/004_platform.sql");

const RECEIPT_HASH_SQL: &str = "SELECT body_hash FROM platform_inbound_receipts WHERE event_id=$1";
const PURGE_SQL: &str = "WITH batch AS MATERIALIZED (SELECT event_id FROM platform_inbound_receipts WHERE received_at < $1 ORDER BY received_at,event_id LIMIT $2 FOR UPDATE SKIP LOCKED) DELETE FROM platform_inbound_receipts WHERE event_id IN (SELECT event_id FROM batch)";
#[cfg(feature = "trace-validation")]
const PURGE_RETURNING_SQL: &str = "WITH batch AS MATERIALIZED (SELECT event_id FROM platform_inbound_receipts WHERE received_at < $1 ORDER BY received_at,event_id LIMIT $2 FOR UPDATE SKIP LOCKED) DELETE FROM platform_inbound_receipts WHERE event_id IN (SELECT event_id FROM batch) RETURNING event_id";

/// The sender may redeliver an event for up to 30 days.
const RECEIPT_RETENTION: jiff::SignedDuration = jiff::SignedDuration::from_hours(30 * 24);

/// The purge of `platform_inbound_receipts` for the maintenance run.
///
/// It deletes receipts 30 days after they arrived.
#[must_use]
pub fn purges(pool: &PgPool) -> Purges {
    let inbox = PostgresPlatformInbox::new(pool.clone());
    Purges::new().with("platform_inbound_receipts", move |now| {
        let inbox = inbox.clone();
        async move {
            inbox
                .purge_received_before(cutoff(now, RECEIPT_RETENTION), PURGE_BATCH.get())
                .await
                .map(|deleted| PurgeBatch::of(deleted, PURGE_BATCH))
        }
    })
}

#[derive(Clone)]
pub struct PostgresPlatformInbox {
    pool: PgPool,
    trace: SuiteInboxTrace,
}
impl PostgresPlatformInbox {
    /// With the `trace-validation` feature and `BAUKIT_TRACE_DIR` set, the
    /// inbox logs SuiteInbox trace lines under a process name of its own (see
    /// [`SuiteInboxTrace`]). Otherwise it logs nothing.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            trace: SuiteInboxTrace::for_inbox(),
        }
    }
    /// Replaces the trace [`Self::new`] read from the environment.
    #[must_use]
    pub fn with_trace(mut self, trace: SuiteInboxTrace) -> Self {
        self.trace = trace;
        self
    }
    /// Purge a bounded batch. Keep receipts for at least 30 days before pruning.
    ///
    /// The purge locks the rows with `FOR UPDATE`, so the database role needs SELECT, DELETE and
    /// UPDATE on at least one column of `platform_inbound_receipts`.
    ///
    /// # Errors
    ///
    /// `PlatformError::Invalid` when `batch` is 0. `Unavailable` when the database query fails.
    pub async fn purge_received_before(
        &self,
        cutoff: jiff::Timestamp,
        batch: u32,
    ) -> Result<u64, PlatformError> {
        if batch == 0 {
            return Err(PlatformError::Invalid);
        }
        #[cfg(feature = "trace-validation")]
        if self.trace.0.active() {
            return self.purge_traced(cutoff, batch).await;
        }
        Ok(sqlx::query(PURGE_SQL)
            .bind(cutoff.to_sqlx())
            .bind(i64::from(batch))
            .execute(&self.pool)
            .await
            .map_err(|error| storage(&error))?
            .rows_affected())
    }
    /// The purge with one `Purge` line per deleted receipt, in its transaction.
    #[cfg(feature = "trace-validation")]
    async fn purge_traced(
        &self,
        cutoff: jiff::Timestamp,
        batch: u32,
    ) -> Result<u64, PlatformError> {
        let mut tx = self.pool.begin().await.map_err(|error| storage(&error))?;
        let traced = self.trace.0.lock_exclusive(&mut tx).await;
        let purged: Vec<String> = sqlx::query_scalar(PURGE_RETURNING_SQL)
            .bind(cutoff.to_sqlx())
            .bind(i64::from(batch))
            .fetch_all(&mut *tx)
            .await
            .map_err(|error| storage(&error))?;
        if traced {
            for event_id in &purged {
                self.trace.0.purged(&mut tx, event_id).await;
            }
        }
        tx.commit().await.map_err(|error| storage(&error))?;
        u64::try_from(purged.len()).map_err(|_| PlatformError::Unavailable)
    }
}
impl PlatformInbox for PostgresPlatformInbox {
    async fn receive<H: PlatformEventHandler>(
        &self,
        event: &PlatformEvent,
        body_hash: [u8; 32],
        handler: &H,
    ) -> Result<ReceiptOutcome, PlatformError> {
        // Avoid network work for completed receipts, releasing the connection
        // before prepare. The transactional insert below resolves concurrent claims.
        let event_id = &event.envelope().event_id;
        let request = &mut self.trace.0.request(&self.pool, event).await;
        let previous = request
            .pre_read(&self.pool, RECEIPT_HASH_SQL, event_id, &body_hash)
            .await
            .map_err(|error| storage(&error))?;
        if let Some(previous) = previous {
            return receipt_outcome(&previous, &body_hash);
        }
        let known = !matches!(event.kind(), PlatformEventKind::Unknown);
        let prepared = if known {
            handler.prepare(event).await?
        } else {
            None
        };
        let mut tx = self.pool.begin().await.map_err(|error| storage(&error))?;
        request.lock(&mut tx).await;
        let inserted = sqlx::query("INSERT INTO platform_inbound_receipts(event_id,body_hash) VALUES($1,$2) ON CONFLICT DO NOTHING")
            .bind(event_id).bind(body_hash.as_slice())
            .execute(&mut *tx).await.map_err(|error| storage(&error))?.rows_affected();
        if inserted == 0 {
            let previous: Vec<u8> = sqlx::query_scalar(RECEIPT_HASH_SQL)
                .bind(event_id)
                .fetch_one(&mut *tx)
                .await
                .map_err(|error| storage(&error))?;
            let outcome = receipt_outcome(&previous, &body_hash);
            if request.active() {
                request
                    .committing(&mut tx, pre_read_outcome(Some(&previous), &body_hash))
                    .await;
                tx.commit().await.map_err(|error| storage(&error))?;
            }
            return outcome;
        }
        always!(inserted == 1, "suite.inbox.exactly_one_effect", { inserted: inserted });
        reachable!("suite.inbox.applied");
        if known {
            let mut context = EventContext::with_postgres(&mut tx);
            handle_prepared(handler, prepared.as_ref(), event, &mut context).await?;
        }
        request.committing(&mut tx, "applied").await;
        tx.commit().await.map_err(|error| storage(&error))?;
        Ok(ReceiptOutcome::Applied)
    }
}
fn receipt_outcome(previous: &[u8], body_hash: &[u8]) -> Result<ReceiptOutcome, PlatformError> {
    if previous == body_hash {
        Ok(ReceiptOutcome::Duplicate)
    } else {
        Err(PlatformError::EventIdConflict)
    }
}
#[derive(Clone)]
pub struct PostgresEntitlementCache {
    pool: PgPool,
}
impl PostgresEntitlementCache {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
    /// Remove all subject snapshots in the caller's erasure transaction.
    ///
    /// # Errors
    ///
    /// `PlatformError::Unavailable` when the database query fails.
    pub async fn forget_in_transaction(
        subject: &str,
        connection: &mut PgConnection,
    ) -> Result<(), PlatformError> {
        sqlx::query("DELETE FROM platform_entitlement_cache WHERE subject=$1")
            .bind(subject)
            .execute(connection)
            .await
            .map_err(|error| storage(&error))?;
        Ok(())
    }
    /// # Errors
    ///
    /// `PlatformError::Invalid` when the snapshot has an empty subject, product id or tier, a
    /// negative `valid_until`, or a revision above the ticket maximum.
    /// `Unavailable` when the database query fails.
    pub async fn store_in_transaction(
        snapshot: &EntitlementSnapshot,
        connection: &mut PgConnection,
    ) -> Result<(), PlatformError> {
        snapshot.validate()?;
        sqlx::query("INSERT INTO platform_entitlement_cache(subject,product_id,tier,features,revision,valid_until,grace_until) VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(subject,product_id) DO UPDATE SET tier=EXCLUDED.tier,features=EXCLUDED.features,revision=EXCLUDED.revision,valid_until=EXCLUDED.valid_until,grace_until=EXCLUDED.grace_until,updated_at=now() WHERE platform_entitlement_cache.revision < EXCLUDED.revision OR (platform_entitlement_cache.revision=EXCLUDED.revision AND platform_entitlement_cache.valid_until < EXCLUDED.valid_until)")
            .bind(&snapshot.subject).bind(&snapshot.product_id).bind(&snapshot.tier)
            .bind(sqlx::types::Json(&snapshot.features)).bind(i64::try_from(snapshot.revision).map_err(|_| PlatformError::Invalid)?)
            .bind(snapshot.valid_until).bind(snapshot.grace_until)
            .execute(connection).await.map_err(|error| storage(&error))?;
        Ok(())
    }
}
#[derive(sqlx::FromRow)]
struct SnapshotRow {
    subject: String,
    product_id: String,
    tier: String,
    features: sqlx::types::Json<Vec<String>>,
    revision: i64,
    valid_until: i64,
    grace_until: Option<i64>,
}
impl SnapshotRow {
    fn into_snapshot(self) -> Result<EntitlementSnapshot, PlatformError> {
        Ok(EntitlementSnapshot {
            subject: self.subject,
            product_id: self.product_id,
            tier: self.tier,
            features: self.features.0,
            revision: u64::try_from(self.revision).map_err(|_| PlatformError::Invalid)?,
            valid_until: self.valid_until,
            grace_until: self.grace_until,
        })
    }
}
impl EntitlementCache for PostgresEntitlementCache {
    async fn get(
        &self,
        subject: &str,
        product_id: &str,
        now: i64,
    ) -> Result<Option<EntitlementSnapshot>, PlatformError> {
        let row: Option<SnapshotRow> = sqlx::query_as("SELECT subject,product_id,tier,features,revision,valid_until,grace_until FROM platform_entitlement_cache WHERE subject=$1 AND product_id=$2 AND valid_until>$3")
            .bind(subject).bind(product_id).bind(now).fetch_optional(&self.pool).await.map_err(|error| storage(&error))?;
        row.map(SnapshotRow::into_snapshot).transpose()
    }
    async fn retained(
        &self,
        subject: &str,
        product_id: &str,
    ) -> Result<Option<EntitlementSnapshot>, PlatformError> {
        let row: Option<SnapshotRow> = sqlx::query_as("SELECT subject,product_id,tier,features,revision,valid_until,grace_until FROM platform_entitlement_cache WHERE subject=$1 AND product_id=$2")
            .bind(subject).bind(product_id).fetch_optional(&self.pool).await.map_err(|error| storage(&error))?;
        row.map(SnapshotRow::into_snapshot).transpose()
    }
    async fn revision(&self, subject: &str, product_id: &str) -> Result<u64, PlatformError> {
        let revision: Option<i64> = sqlx::query_scalar(
            "SELECT revision FROM platform_entitlement_cache WHERE subject=$1 AND product_id=$2",
        )
        .bind(subject)
        .bind(product_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| storage(&error))?;
        u64::try_from(revision.unwrap_or(0)).map_err(|_| PlatformError::Invalid)
    }
    async fn forget(&self, subject: &str) -> Result<(), PlatformError> {
        let mut connection = self.pool.acquire().await.map_err(|error| storage(&error))?;
        Self::forget_in_transaction(subject, &mut connection).await
    }
    async fn store(&self, snapshot: &EntitlementSnapshot) -> Result<(), PlatformError> {
        let mut connection = self.pool.acquire().await.map_err(|error| storage(&error))?;
        Self::store_in_transaction(snapshot, &mut connection).await
    }
    async fn store_in_context(
        &self,
        snapshot: &EntitlementSnapshot,
        context: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        match context.postgres() {
            Some(connection) => Self::store_in_transaction(snapshot, connection).await,
            None => self.store(snapshot).await,
        }
    }
}
fn storage(error: &sqlx::Error) -> PlatformError {
    tracing::warn!(
        error = baukit_jobs::database_error_without_values(error),
        "platform storage failed"
    );
    PlatformError::Unavailable
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::postgres::PgPoolOptions;

    #[test]
    fn receipt_retention_is_thirty_days() {
        assert_eq!(RECEIPT_RETENTION, jiff::SignedDuration::from_hours(720));
    }

    #[tokio::test]
    async fn purges_registers_platform_inbound_receipts() {
        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://localhost/unused")
            .expect("lazy pool");
        assert_eq!(
            purges(&pool).tables().collect::<Vec<_>>(),
            ["platform_inbound_receipts"]
        );
    }
}
