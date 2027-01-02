use super::cache::{CONTESTED_VALID_UNTIL, Origin};
use super::inbox_trace::pre_read_outcome;
use super::*;
use baukit_core::error_text::error_without_values;
use baukit_core::maintenance::{PURGE_BATCH, PurgeBatch, Purges, cutoff};
use baukit_core::savepoint::{BEGIN_LENT, take_back_transaction};
use baukit_erasure::{
    ErasureError, PostgresErasureStore, WriteFence, try_begin_fenced_write,
    try_begin_fenced_write_or, with_system_writes,
};
use baukit_runtime::answer_limit::answered_on;
use baukit_trace::{always, reachable};
use jiff_sqlx::ToSqlx;
use sqlx::{PgConnection, PgPool};

/// Copy into a forward product migration. No peer-link or jobs schema required.
pub const PLATFORM_MIGRATION_SQL: &str = include_str!("../../migrations/004_platform.sql");

const RECEIPT_HASH_SQL: &str = "SELECT body_hash FROM platform_inbound_receipts WHERE event_id=$1";
const PURGE_SQL: &str = "WITH batch AS MATERIALIZED (SELECT event_id FROM platform_inbound_receipts WHERE received_at < $1 ORDER BY received_at,event_id LIMIT $2 FOR UPDATE SKIP LOCKED) DELETE FROM platform_inbound_receipts WHERE event_id IN (SELECT event_id FROM batch)";
#[cfg(feature = "trace-validation")]
const PURGE_RETURNING_SQL: &str = "WITH batch AS MATERIALIZED (SELECT event_id FROM platform_inbound_receipts WHERE received_at < $1 ORDER BY received_at,event_id LIMIT $2 FOR UPDATE SKIP LOCKED) DELETE FROM platform_inbound_receipts WHERE event_id IN (SELECT event_id FROM batch) RETURNING event_id";

/// How long the maintenance job waits for one batch. The network may have dropped the connection.
const PURGE_LIMIT: std::time::Duration = std::time::Duration::from_mins(5);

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
    /// UPDATE on at least one column of `platform_inbound_receipts`. It ends after 5 minutes, also
    /// when PostgreSQL never answers, and the next run deletes what is left.
    ///
    /// # Errors
    ///
    /// `PlatformError::Invalid` when `batch` is 0. `Unavailable` when the database query fails or
    /// takes too long.
    pub async fn purge_received_before(
        &self,
        cutoff: jiff::Timestamp,
        batch: u32,
    ) -> Result<u64, PlatformError> {
        if batch == 0 {
            return Err(PlatformError::Invalid);
        }
        self.purge_within(PURGE_LIMIT, cutoff, batch).await
    }

    async fn purge_within(
        &self,
        limit: std::time::Duration,
        cutoff: jiff::Timestamp,
        batch: u32,
    ) -> Result<u64, PlatformError> {
        answered_on(&self.pool, limit, async |connection| {
            #[cfg(feature = "trace-validation")]
            if self.trace.0.active() {
                return self.purge_traced(connection, cutoff, batch).await;
            }
            let deleted = sqlx::query(PURGE_SQL)
                .bind(cutoff.to_sqlx())
                .bind(i64::from(batch))
                .execute(connection)
                .await?;
            Ok(deleted.rows_affected())
        })
        .await
        .map_err(|error| storage(&error))
    }
    /// The purge with one `Purge` line per deleted receipt, in its transaction.
    #[cfg(feature = "trace-validation")]
    async fn purge_traced(
        &self,
        transaction: &mut PgConnection,
        cutoff: jiff::Timestamp,
        batch: u32,
    ) -> Result<u64, sqlx::Error> {
        let traced = self.trace.0.lock_exclusive(transaction).await;
        let purged: Vec<String> = sqlx::query_scalar(PURGE_RETURNING_SQL)
            .bind(cutoff.to_sqlx())
            .bind(i64::from(batch))
            .fetch_all(&mut *transaction)
            .await?;
        if traced {
            for event_id in &purged {
                self.trace.0.purged(transaction, event_id).await;
            }
        }
        u64::try_from(purged.len()).map_err(|error| sqlx::Error::Decode(error.into()))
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
        let mut tx = self
            .pool
            .begin_with(BEGIN_LENT)
            .await
            .map_err(|error| storage(&error))?;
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
            take_back_transaction(&mut tx)
                .await
                .inspect_err(crate::adapters::postgres::warn_of(
                    "PlatformEventHandler::handle",
                ))
                .map_err(|error| storage(&error))?;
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
/// [`EntitlementCache`] on `platform_entitlement_cache`.
///
/// Inside [`baukit_erasure::with_write_fence`] a store passes the erasure fence, and it never
/// waits for the subject lock. When the fence refuses the session or another write holds the lock,
/// the store updates the row of the subject if there is one and creates none.
///
/// The version of a row is its `xmin`, the transaction that wrote it. Reading a system column needs
/// `SELECT` on the whole table, so grant the login that, not single columns.
#[derive(Clone)]
pub struct PostgresEntitlementCache {
    pool: PgPool,
    erasures: Option<PostgresErasureStore>,
}
impl PostgresEntitlementCache {
    /// A cache that keeps a late platform event or read from creating a row for an erased subject.
    ///
    /// The event writes under the subject lock of `erasures`. Once an erasure fenced its subject,
    /// an event only updates a row that is there. A person who signs in again gets the row from
    /// the first read that pulls the entitlement, and later events update it. The time of the
    /// event does not count, because the platform can also send one between the erasure and the
    /// next sign-in. An event that stores nothing is handled, so the inbox writes its receipt and
    /// the platform does not send it again.
    ///
    /// A read outside [`baukit_erasure::with_write_fence`], such as one of a worker, follows the
    /// same rule. Inside it the login time of the session decides.
    ///
    /// The subject of the entitlement has to be a subject that the erasure fences. Name it in
    /// [`baukit_erasure::ProductErasure::further_subjects`] when it is not the login itself.
    #[must_use]
    pub fn new<C: baukit_core::clock::Clock>(
        pool: PgPool,
        erasures: PostgresErasureStore<C>,
    ) -> Self {
        Self {
            pool,
            erasures: Some(erasures.with_clock(baukit_core::clock::SystemClock)),
        }
    }
    /// A cache for a product without sign-in, which erases no account. It stores every entitlement.
    ///
    /// A process of a product with accounts may use it too, if it stores entitlements only for
    /// subjects that no erasure fences, such as organizations.
    #[must_use]
    pub const fn without_accounts(pool: PgPool) -> Self {
        Self {
            pool,
            erasures: None,
        }
    }
    /// Stores `snapshot` over the row of its subject by the rule of
    /// [`EntitlementCache::store_after`], and nothing when there is no row.
    async fn update_in_transaction(
        origin: Origin<'_>,
        snapshot: &EntitlementSnapshot,
        connection: &mut PgConnection,
    ) -> Result<(), PlatformError> {
        Self::write(Self::statements().1, origin, snapshot, connection).await
    }
    async fn upsert_in_transaction(
        origin: Origin<'_>,
        snapshot: &EntitlementSnapshot,
        connection: &mut PgConnection,
    ) -> Result<(), PlatformError> {
        Self::write(Self::statements().0, origin, snapshot, connection).await
    }
    /// The upsert and the update that follow `StoredEntitlement::merged`. `$8` is the version of
    /// the row that the pull began with, `$9` says that there was a pull, `$10` that the
    /// snapshot is free, and `$11` is the `valid_until` of a contested row.
    const fn statements() -> (&'static str, &'static str) {
        macro_rules! unchanged {
            () => {
                "(cached.xmin::text IS NOT DISTINCT FROM $8::text)"
            };
        }
        macro_rules! cached_free {
            () => {
                "(cached.tier = 'free' AND cached.features = '[]'::jsonb)"
            };
        }
        macro_rules! replaces {
            () => {
                concat!(
                    "((",
                    unchanged!(),
                    " AND ",
                    cached_free!(),
                    ") \
                     OR ((cached.revision < $5 \
                          OR (cached.revision = $5 AND cached.valid_until < $6)) \
                         AND (NOT $9 OR ",
                    unchanged!(),
                    " OR ",
                    cached_free!(),
                    " = $10)))"
                )
            };
        }
        macro_rules! merge {
            () => {
                concat!(
                    "SET (tier, features, revision, valid_until, grace_until) = (\
                     SELECT $3::text, $4::jsonb, $5::bigint, $6::bigint, $7::bigint WHERE ",
                    replaces!(),
                    " UNION ALL \
                     SELECT 'free', '[]'::jsonb, GREATEST(cached.revision, $5), $11::bigint, NULL \
                     WHERE NOT ",
                    replaces!(),
                    "), updated_at = now() WHERE ",
                )
            };
        }
        macro_rules! changes {
            () => {
                concat!(
                    "(",
                    replaces!(),
                    " OR ($9 AND NOT ",
                    unchanged!(),
                    " AND (",
                    cached_free!(),
                    " OR $10)))"
                )
            };
        }
        (
            concat!(
                "INSERT INTO platform_entitlement_cache AS cached \
                 (subject, product_id, tier, features, revision, valid_until, grace_until) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7) \
                 ON CONFLICT (subject, product_id) DO UPDATE ",
                merge!(),
                changes!()
            ),
            concat!(
                "UPDATE platform_entitlement_cache AS cached ",
                merge!(),
                "cached.subject = $1 AND cached.product_id = $2 AND ",
                changes!()
            ),
        )
    }
    async fn write(
        statement: &'static str,
        origin: Origin<'_>,
        snapshot: &EntitlementSnapshot,
        connection: &mut PgConnection,
    ) -> Result<(), PlatformError> {
        snapshot.validate()?;
        let (pulled, seen) = match origin {
            Origin::Direct => (false, None),
            Origin::Pull(seen) => (true, seen.map(RowVersion::token)),
        };
        let revision = i64::try_from(snapshot.revision).map_err(|_| PlatformError::Invalid)?;
        sqlx::query(statement)
            .bind(&snapshot.subject)
            .bind(&snapshot.product_id)
            .bind(&snapshot.tier)
            .bind(sqlx::types::Json(&snapshot.features))
            .bind(revision)
            .bind(snapshot.valid_until)
            .bind(snapshot.grace_until)
            .bind(seen)
            .bind(pulled)
            .bind(snapshot.is_free())
            .bind(CONTESTED_VALID_UNTIL)
            .execute(connection)
            .await
            .map_err(|error| storage(&error))?;
        Ok(())
    }
    async fn store_from(
        &self,
        origin: Origin<'_>,
        snapshot: &EntitlementSnapshot,
    ) -> Result<(), PlatformError> {
        let begun = match &self.erasures {
            Some(erasures) => {
                let fence = WriteFence::new(erasures.clone(), &snapshot.subject, None);
                try_begin_fenced_write_or(&fence).await
            }
            None => with_system_writes(try_begin_fenced_write(&self.pool)).await,
        };
        match begun {
            Ok(Some(mut transaction)) => {
                Self::upsert_in_transaction(origin, snapshot, &mut transaction).await?;
                return transaction.commit().await.map_err(|error| storage(&error));
            }
            Ok(None) => {}
            Err(ErasureError::ProfileErased) => {
                tracing::info!("a read creates no entitlement row for an erased subject");
            }
            Err(error) => return Err(erasure(&error)),
        }
        let mut connection = self.pool.acquire().await.map_err(|error| storage(&error))?;
        Self::update_in_transaction(origin, snapshot, &mut connection).await
    }
    async fn store_from_in_context(
        &self,
        origin: Origin<'_>,
        snapshot: &EntitlementSnapshot,
        context: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        let Some(connection) = context.postgres() else {
            return self.store_from(origin, snapshot).await;
        };
        if let Some(erasures) = &self.erasures
            && erasures
                .lock_and_check_erased(connection, &snapshot.subject)
                .await
                .map_err(|error| erasure(&error))?
        {
            tracing::info!("a platform event creates no entitlement row for an erased subject");
            return Self::update_in_transaction(origin, snapshot, connection).await;
        }
        Self::upsert_in_transaction(origin, snapshot, connection).await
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
        Self::upsert_in_transaction(Origin::Direct, snapshot, connection).await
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
#[derive(sqlx::FromRow)]
struct VersionedRow {
    #[sqlx(flatten)]
    row: SnapshotRow,
    version: String,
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
    async fn stored(
        &self,
        subject: &str,
        product_id: &str,
    ) -> Result<Option<StoredEntitlement>, PlatformError> {
        let row: Option<VersionedRow> = sqlx::query_as("SELECT subject,product_id,tier,features,revision,valid_until,grace_until,xmin::text AS version FROM platform_entitlement_cache WHERE subject=$1 AND product_id=$2")
            .bind(subject).bind(product_id).fetch_optional(&self.pool).await.map_err(|error| storage(&error))?;
        row.map(|VersionedRow { row, version }| {
            Ok(StoredEntitlement {
                snapshot: row.into_snapshot()?,
                version: RowVersion::from_token(version),
            })
        })
        .transpose()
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
    async fn require_revision(
        &self,
        subject: &str,
        product_id: &str,
        revision: u64,
    ) -> Result<(), PlatformError> {
        let expired = EntitlementSnapshot::expired_at(subject, product_id, revision);
        let mut connection = self.pool.acquire().await.map_err(|error| storage(&error))?;
        Self::store_in_transaction(&expired, &mut connection).await
    }
    async fn forget(&self, subject: &str) -> Result<(), PlatformError> {
        let mut connection = self.pool.acquire().await.map_err(|error| storage(&error))?;
        Self::forget_in_transaction(subject, &mut connection).await
    }
    async fn store(&self, snapshot: &EntitlementSnapshot) -> Result<(), PlatformError> {
        self.store_from(Origin::Direct, snapshot).await
    }
    async fn store_after(
        &self,
        seen: Option<&StoredEntitlement>,
        snapshot: &EntitlementSnapshot,
    ) -> Result<(), PlatformError> {
        self.store_from(Origin::pull(seen), snapshot).await
    }
    async fn store_in_context(
        &self,
        snapshot: &EntitlementSnapshot,
        context: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        self.store_from_in_context(Origin::Direct, snapshot, context)
            .await
    }
    async fn store_after_in_context(
        &self,
        seen: Option<&StoredEntitlement>,
        snapshot: &EntitlementSnapshot,
        context: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        self.store_from_in_context(Origin::pull(seen), snapshot, context)
            .await
    }
}
pub(super) fn erasure(error: &ErasureError) -> PlatformError {
    if let ErasureError::Database(error) = error {
        return storage(error);
    }
    tracing::warn!(error = %error_without_values(error), "erasure fence of the platform storage failed");
    PlatformError::Unavailable
}
pub(super) fn storage(error: &sqlx::Error) -> PlatformError {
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

    #[path = "purge_limit.rs"]
    mod purge_limit;
}
