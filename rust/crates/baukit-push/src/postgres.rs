mod owner_erasure;

use jiff_sqlx::{Timestamp as SqlTimestamp, ToSqlx};
use std::{collections::BTreeMap, num::NonZeroU32};

use baukit_core::maintenance::{PURGE_BATCH, PurgeBatch, Purges, cutoff};
use jiff::{SignedDuration, Timestamp, civil::Date, tz::TimeZone};
use sqlx::{PgConnection, PgExecutor, PgPool, Row as _, postgres::PgRow};
use uuid::Uuid;

use owner_erasure::ErasureDatabase;

use crate::{
    ClaimToken, DEFAULT_DEVICES_PER_OWNER, DeliveryClaim, DeliveryClaimStore, DeviceInstallSecret,
    DevicePlatform, DeviceRegistration, DeviceRegistry, DeviceTimeZone, DeviceToken,
    PendingReceipt, PendingReceiptStore, PushStoreError, PushTicketId, RECEIPT_RETENTION,
    RegisteredDevice, RegistrationOutcome, TakeoverDecision, install_secret::digests_match,
    takeover_decision,
};

/// A claim only has to outlive the local day it guards in every time zone.
const CLAIM_RETENTION: SignedDuration = SignedDuration::from_hours(30 * 24);

const OWNER_LOCK_NAMESPACE: &str = "baukit_push.devices:";

/// PostgreSQL [`DeviceRegistry`] over the table in
/// [`POSTGRES_PUSH_DEVICES_MIGRATION_SQL`](crate::POSTGRES_PUSH_DEVICES_MIGRATION_SQL).
///
/// `register` and `rotate` run in one transaction under a per-owner advisory
/// lock, so concurrent registrations for one owner cannot overshoot the cap.
/// The token is the primary key. A token another owner holds moves only with
/// its stored install secret, or when its row predates install secrets.
#[derive(Clone, Debug)]
pub struct PostgresDeviceRegistry {
    pool: PgPool,
    devices_per_owner: NonZeroU32,
}

impl PostgresDeviceRegistry {
    /// Creates a registry that keeps [`DEFAULT_DEVICES_PER_OWNER`] devices per owner.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self {
            pool,
            devices_per_owner: DEFAULT_DEVICES_PER_OWNER,
        }
    }

    /// Sets how many devices each owner keeps before the oldest are evicted.
    #[must_use]
    pub const fn with_devices_per_owner(mut self, maximum: NonZeroU32) -> Self {
        self.devices_per_owner = maximum;
        self
    }

    async fn register_device(
        &self,
        previous: Option<DeviceToken>,
        registration: DeviceRegistration,
    ) -> Result<RegistrationOutcome, PushStoreError> {
        let mut transaction = self.pool.begin().await.map_err(PushStoreError::internal)?;
        lock_owner(&mut transaction, registration.owner_id)
            .await
            .map_err(PushStoreError::internal)?;
        if let Some(previous) = previous.filter(|previous| *previous != registration.token) {
            delete_owned(&mut *transaction, registration.owner_id, &previous)
                .await
                .map_err(PushStoreError::internal)?;
        }
        let digest = registration.secret_digest();
        let stored = stored_owner(&mut transaction, &registration.token)
            .await
            .map_err(PushStoreError::internal)?;
        match takeover_decision(
            stored
                .as_ref()
                .map(|(owner, hash)| (*owner, hash.as_deref())),
            registration.owner_id,
            digest.as_deref(),
        ) {
            TakeoverDecision::Refuse => return Err(PushStoreError::TokenHeldByAnotherOwner),
            TakeoverDecision::MoveLegacy => tracing::warn!(
                target: "baukit_push",
                "device token moved to another owner without an install secret"
            ),
            TakeoverDecision::Keep | TakeoverDecision::Move => {}
        }
        if !upsert_device(&mut *transaction, &registration, digest.as_deref())
            .await
            .map_err(PushStoreError::internal)?
        {
            return Err(PushStoreError::TokenHeldByAnotherOwner);
        }
        let evicted = evict_over_cap(
            &mut transaction,
            registration.owner_id,
            &registration.token,
            self.devices_per_owner,
        )
        .await
        .map_err(PushStoreError::internal)?;
        transaction
            .commit()
            .await
            .map_err(PushStoreError::internal)?;
        Ok(RegistrationOutcome { evicted })
    }

    async fn unregister_device(
        &self,
        owner_id: Uuid,
        token: DeviceToken,
    ) -> Result<bool, PushStoreError> {
        delete_owned(&self.pool, owner_id, &token)
            .await
            .map(|deleted| deleted == 1)
            .map_err(PushStoreError::internal)
    }

    async fn unregister_installed_device(
        &self,
        token: DeviceToken,
        secret: DeviceInstallSecret,
    ) -> Result<bool, PushStoreError> {
        let mut transaction = self.pool.begin().await.map_err(PushStoreError::internal)?;
        let Some((owner_id, Some(stored))) = stored_owner(&mut transaction, &token)
            .await
            .map_err(PushStoreError::internal)?
        else {
            return Ok(false);
        };
        if !digests_match(&stored, &secret.digest()) {
            return Ok(false);
        }
        let deleted = delete_owned(&mut *transaction, owner_id, &token)
            .await
            .map_err(PushStoreError::internal)?;
        transaction
            .commit()
            .await
            .map_err(PushStoreError::internal)?;
        Ok(deleted == 1)
    }

    async fn list_devices(&self, owner_id: Uuid) -> Result<Vec<RegisteredDevice>, PushStoreError> {
        let rows = sqlx::query(
            "SELECT owner_id, token, platform, time_zone, created_at, last_registered_at
             FROM push_devices WHERE owner_id = $1
             ORDER BY last_registered_at DESC, created_at DESC, token DESC",
        )
        .bind(owner_id)
        .fetch_all(&self.pool)
        .await
        .map_err(PushStoreError::internal)?;
        rows.iter().map(registered_device).collect()
    }

    async fn invalidate_tokens(
        &self,
        tokens: Vec<DeviceToken>,
        sent_at: Timestamp,
    ) -> Result<u64, PushStoreError> {
        if tokens.is_empty() {
            return Ok(0);
        }
        let deleted = sqlx::query(
            "DELETE FROM push_devices WHERE token = ANY($1) AND last_registered_at <= $2",
        )
        .bind(tokens.iter().map(DeviceToken::expose).collect::<Vec<_>>())
        .bind(sent_at.to_sqlx())
        .execute(&self.pool)
        .await
        .map_err(PushStoreError::internal)?
        .rows_affected();
        Ok(deleted)
    }
}

impl DeviceRegistry for PostgresDeviceRegistry {
    fn register(
        &self,
        registration: DeviceRegistration,
    ) -> impl Future<Output = Result<RegistrationOutcome, PushStoreError>> + Send {
        self.register_device(None, registration)
    }

    fn rotate(
        &self,
        previous: DeviceToken,
        registration: DeviceRegistration,
    ) -> impl Future<Output = Result<RegistrationOutcome, PushStoreError>> + Send {
        self.register_device(Some(previous), registration)
    }

    fn unregister(
        &self,
        owner_id: Uuid,
        token: DeviceToken,
    ) -> impl Future<Output = Result<bool, PushStoreError>> + Send {
        self.unregister_device(owner_id, token)
    }

    fn unregister_installation(
        &self,
        token: DeviceToken,
        secret: DeviceInstallSecret,
    ) -> impl Future<Output = Result<bool, PushStoreError>> + Send {
        self.unregister_installed_device(token, secret)
    }

    fn list_for_owner(
        &self,
        owner_id: Uuid,
    ) -> impl Future<Output = Result<Vec<RegisteredDevice>, PushStoreError>> + Send {
        self.list_devices(owner_id)
    }

    fn invalidate(
        &self,
        tokens: Vec<DeviceToken>,
        sent_at: Timestamp,
    ) -> impl Future<Output = Result<u64, PushStoreError>> + Send {
        self.invalidate_tokens(tokens, sent_at)
    }

    async fn erase_owner(&self, owner_id: Uuid) -> Result<u64, PushStoreError> {
        erase_owner_push_devices(&self.pool, owner_id)
            .await
            .map_err(PushStoreError::internal)
    }
}

/// Deletes every device of one owner and returns how many rows went.
///
/// Call it with [`erase_owner_delivery_claims`] and [`erase_owner_pending_receipts`] in one
/// `READ COMMITTED` transaction, in any order. The first call waits for a registration, claim or
/// ticket that is being stored, so the calls delete that row too. In separate transactions, call
/// this one first.
///
/// A ticket recorded later finds no device and is skipped. A later claim is refused by the foreign
/// key to the owner, or by [`PostgresDeliveryClaimStore::with_device_check`].
///
/// Delete the owner row after these calls, not before. A claim, ticket or registration that is
/// being stored holds the lock they wait for and waits for the owner row itself, so PostgreSQL
/// would end one of the two with a deadlock error.
///
/// Products whose owner foreign key uses `ON DELETE CASCADE` get this for free.
/// Call it inside the product's erasure transaction when the owner row is kept
/// or no foreign key exists.
///
/// Pass `&PgPool`, or `&mut PgConnection` such as `&mut *transaction`. sqlx does not see a
/// transaction opened with a plain `BEGIN` statement, and this call would commit it.
///
/// # Errors
///
/// Returns any database error unchanged.
pub async fn erase_owner_push_devices<D>(database: D, owner_id: Uuid) -> Result<u64, sqlx::Error>
where
    D: ErasureDatabase,
{
    database
        .erase_rows("DELETE FROM push_devices WHERE owner_id = $1", owner_id)
        .await
}

/// PostgreSQL [`DeliveryClaimStore`] over the table in
/// [`POSTGRES_PUSH_DELIVERY_CLAIMS_MIGRATION_SQL`](crate::POSTGRES_PUSH_DELIVERY_CLAIMS_MIGRATION_SQL).
///
/// A claim is one `INSERT ... ON CONFLICT DO NOTHING` on the primary key
/// `(owner_id, local_date, kind)`, so exactly one concurrent claimer wins.
///
/// A worker may still claim for an owner whose account was erased in the meantime. A foreign key
/// from `owner_id` to the owner table refuses that row, and `claim` answers `None`. A product
/// without that key turns on [`Self::with_device_check`].
#[derive(Clone, Debug)]
pub struct PostgresDeliveryClaimStore {
    pool: PgPool,
    needs_device: bool,
}

impl PostgresDeliveryClaimStore {
    /// Creates a claim store on the pool. Every owner may claim.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self {
            pool,
            needs_device: false,
        }
    }

    /// Lets only owners with a row in `push_devices` claim, so a claim after the owner's erasure
    /// stores nothing. Everybody else gets `None`.
    ///
    /// Turn it on when `push_delivery_claims` has no foreign key to the owner. Leave it off when
    /// some recipients are not in `push_devices`, such as users with only a web push
    /// subscription: they would never win a claim.
    #[must_use]
    pub const fn with_device_check(mut self) -> Self {
        self.needs_device = true;
        self
    }

    async fn insert_claim(
        &self,
        claim: DeliveryClaim,
        claimed_at: Timestamp,
    ) -> Result<Option<ClaimToken>, PushStoreError> {
        let token = ClaimToken::new();
        let inserted =
            unless_owner_is_gone(self.insert_claim_row(&claim, claimed_at, token).await)?;
        Ok((inserted == 1).then_some(token))
    }

    async fn insert_claim_row(
        &self,
        claim: &DeliveryClaim,
        claimed_at: Timestamp,
        token: ClaimToken,
    ) -> Result<u64, sqlx::Error> {
        let mut transaction = self.pool.begin().await?;
        lock_owner(&mut transaction, claim.owner_id).await?;
        let inserted = sqlx::query(
            "INSERT INTO push_delivery_claims (owner_id, local_date, kind, claimed_at, claim_id)
             SELECT $1, $2, $3, $4, $5
             WHERE NOT $6 OR EXISTS (SELECT 1 FROM push_devices WHERE owner_id = $1)
             ON CONFLICT (owner_id, local_date, kind) DO NOTHING",
        )
        .bind(claim.owner_id)
        .bind(claim.local_date.to_sqlx())
        .bind(claim.kind.as_str())
        .bind(claimed_at.to_sqlx())
        .bind(token.as_uuid())
        .bind(self.needs_device)
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        transaction.commit().await?;
        Ok(inserted)
    }

    async fn delete_claim(
        &self,
        claim: DeliveryClaim,
        token: ClaimToken,
    ) -> Result<bool, PushStoreError> {
        let deleted = sqlx::query(
            "DELETE FROM push_delivery_claims
             WHERE owner_id = $1 AND local_date = $2 AND kind = $3 AND claim_id = $4",
        )
        .bind(claim.owner_id)
        .bind(claim.local_date.to_sqlx())
        .bind(claim.kind.as_str())
        .bind(token.as_uuid())
        .execute(&self.pool)
        .await
        .map_err(PushStoreError::internal)?
        .rows_affected();
        Ok(deleted == 1)
    }

    async fn purge_claims(&self, before: Date, limit: NonZeroU32) -> Result<u64, PushStoreError> {
        purge_delivery_claims(&self.pool, before, limit)
            .await
            .map_err(PushStoreError::internal)
    }
}

impl DeliveryClaimStore for PostgresDeliveryClaimStore {
    fn claim(
        &self,
        claim: DeliveryClaim,
        claimed_at: Timestamp,
    ) -> impl Future<Output = Result<Option<ClaimToken>, PushStoreError>> + Send {
        self.insert_claim(claim, claimed_at)
    }

    fn release(
        &self,
        claim: DeliveryClaim,
        token: ClaimToken,
    ) -> impl Future<Output = Result<bool, PushStoreError>> + Send {
        self.delete_claim(claim, token)
    }

    fn purge(
        &self,
        before: Date,
        limit: NonZeroU32,
    ) -> impl Future<Output = Result<u64, PushStoreError>> + Send {
        self.purge_claims(before, limit)
    }
}

/// Deletes every delivery claim of one owner and returns how many rows went.
///
/// Call it with [`erase_owner_push_devices`] in one `READ COMMITTED` transaction. The first call
/// waits for a claim that is being stored, so this one deletes it too.
///
/// A claim that starts after the erasure is refused by the foreign key to the owner, or by
/// [`PostgresDeliveryClaimStore::with_device_check`]. Without both, its row stays.
///
/// Delete the owner row after these calls, not before. A claim, ticket or registration that is
/// being stored holds the lock they wait for and waits for the owner row itself, so PostgreSQL
/// would end one of the two with a deadlock error.
///
/// Pass `&PgPool`, or `&mut PgConnection` such as `&mut *transaction`. sqlx does not see a
/// transaction opened with a plain `BEGIN` statement, and this call would commit it.
///
/// # Errors
///
/// Returns any database error unchanged.
pub async fn erase_owner_delivery_claims<D>(database: D, owner_id: Uuid) -> Result<u64, sqlx::Error>
where
    D: ErasureDatabase,
{
    database
        .erase_rows(
            "DELETE FROM push_delivery_claims WHERE owner_id = $1",
            owner_id,
        )
        .await
}

/// Deletes one batch of claims for local dates before `before`.
///
/// [`DeliveryClaimStore::purge`] on [`PostgresDeliveryClaimStore`] runs this
/// on its pool; call it directly to purge inside a caller's transaction.
/// Returns the number of deleted rows. Call it again until it returns less
/// than `limit`. Rows locked by a concurrent writer are skipped, not waited on.
///
/// # Errors
///
/// Returns any database error unchanged.
pub async fn purge_delivery_claims<'e, E>(
    executor: E,
    before: Date,
    limit: NonZeroU32,
) -> Result<u64, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let deleted = sqlx::query(
        "WITH batch AS MATERIALIZED (
             SELECT owner_id, local_date, kind FROM push_delivery_claims
             WHERE local_date < $1
             ORDER BY local_date, owner_id, kind
             LIMIT $2
             FOR UPDATE SKIP LOCKED
         )
         DELETE FROM push_delivery_claims WHERE (owner_id, local_date, kind) IN (
             SELECT owner_id, local_date, kind FROM batch
         )",
    )
    .bind(before.to_sqlx())
    .bind(i64::from(limit.get()))
    .execute(executor)
    .await?
    .rows_affected();
    Ok(deleted)
}

/// The purges of `push_delivery_claims` and `push_pending_receipts` for the maintenance run.
///
/// Claims go 30 days after their local date, receipts after [`RECEIPT_RETENTION`].
#[must_use]
pub fn purges(pool: &PgPool) -> Purges {
    let claims = pool.clone();
    let receipts = PostgresPendingReceiptStore::new(pool.clone());
    Purges::new()
        .with("push_delivery_claims", move |now| {
            let pool = claims.clone();
            async move {
                let before = cutoff(now, CLAIM_RETENTION)
                    .to_zoned_datetime(TimeZone::UTC)
                    .date();
                purge_delivery_claims(&pool, before, PURGE_BATCH)
                    .await
                    .map(|deleted| PurgeBatch::of(deleted, PURGE_BATCH))
            }
        })
        .with("push_pending_receipts", move |now| {
            let store = receipts.clone();
            async move {
                store
                    .purge(cutoff(now, RECEIPT_RETENTION), PURGE_BATCH)
                    .await
                    .map(|deleted| PurgeBatch::of(deleted, PURGE_BATCH))
            }
        })
}

/// PostgreSQL [`PendingReceiptStore`] over the table in
/// [`POSTGRES_PUSH_PENDING_RECEIPTS_MIGRATION_SQL`](crate::POSTGRES_PUSH_PENDING_RECEIPTS_MIGRATION_SQL).
///
/// `record` stores a ticket only while its owner has the token in `push_devices`,
/// so a send that ends after the owner's erasure stores nothing. It commits the tickets of
/// each owner in a transaction of their own. When it fails halfway, the tickets of earlier
/// owners stay recorded. Repeat the call with the same receipts: recorded tickets are left
/// unchanged and not counted again.
///
/// `take_due` moves the rows it returns to the retry instant in the same
/// statement and skips rows another poller has locked, so concurrent pollers
/// take disjoint batches.
#[derive(Clone, Debug)]
pub struct PostgresPendingReceiptStore {
    pool: PgPool,
}

impl PostgresPendingReceiptStore {
    /// Creates a pending receipt store on the pool.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    async fn insert_receipts(
        &self,
        receipts: Vec<PendingReceipt>,
        due_at: Timestamp,
    ) -> Result<u64, PushStoreError> {
        let mut by_owner: BTreeMap<Uuid, Vec<PendingReceipt>> = BTreeMap::new();
        for receipt in receipts {
            by_owner.entry(receipt.owner_id).or_default().push(receipt);
        }
        let mut recorded = 0;
        for (owner_id, receipts) in by_owner {
            recorded +=
                unless_owner_is_gone(self.insert_receipts_of(owner_id, &receipts, due_at).await)?;
        }
        Ok(recorded)
    }

    async fn insert_receipts_of(
        &self,
        owner_id: Uuid,
        receipts: &[PendingReceipt],
        due_at: Timestamp,
    ) -> Result<u64, sqlx::Error> {
        let mut transaction = self.pool.begin().await?;
        lock_owner(&mut transaction, owner_id).await?;
        let inserted = sqlx::query(
            "INSERT INTO push_pending_receipts (ticket_id, owner_id, token, sent_at, due_at)
             SELECT t.ticket_id, d.owner_id, d.token, t.sent_at, $5
             FROM UNNEST($2::text[], $3::text[], $4::timestamptz[]) AS t(ticket_id, token, sent_at)
             JOIN push_devices d ON d.owner_id = $1 AND d.token = t.token
             ON CONFLICT (ticket_id) DO NOTHING",
        )
        .bind(owner_id)
        .bind(
            receipts
                .iter()
                .map(|receipt| receipt.ticket.as_str())
                .collect::<Vec<_>>(),
        )
        .bind(
            receipts
                .iter()
                .map(|receipt| receipt.token.expose())
                .collect::<Vec<_>>(),
        )
        .bind(
            receipts
                .iter()
                .map(|receipt| receipt.sent_at.to_sqlx())
                .collect::<Vec<_>>(),
        )
        .bind(due_at.to_sqlx())
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        transaction.commit().await?;
        Ok(inserted)
    }

    async fn take_due_receipts(
        &self,
        now: Timestamp,
        retry_at: Timestamp,
        limit: NonZeroU32,
    ) -> Result<Vec<PendingReceipt>, PushStoreError> {
        let rows = sqlx::query(
            "WITH batch AS MATERIALIZED (
                 SELECT ticket_id FROM push_pending_receipts
                 WHERE due_at <= $1
                 ORDER BY due_at, ticket_id
                 LIMIT $3
                 FOR UPDATE SKIP LOCKED
             )
             UPDATE push_pending_receipts SET due_at = $2
             WHERE ticket_id IN (SELECT ticket_id FROM batch)
             RETURNING ticket_id, owner_id, token, sent_at",
        )
        .bind(now.to_sqlx())
        .bind(retry_at.to_sqlx())
        .bind(i64::from(limit.get()))
        .fetch_all(&self.pool)
        .await
        .map_err(PushStoreError::internal)?;
        rows.iter().map(pending_receipt).collect()
    }

    async fn delete_receipts(&self, tickets: Vec<PushTicketId>) -> Result<u64, PushStoreError> {
        if tickets.is_empty() {
            return Ok(0);
        }
        let deleted = sqlx::query("DELETE FROM push_pending_receipts WHERE ticket_id = ANY($1)")
            .bind(tickets.iter().map(PushTicketId::as_str).collect::<Vec<_>>())
            .execute(&self.pool)
            .await
            .map_err(PushStoreError::internal)?
            .rows_affected();
        Ok(deleted)
    }

    async fn purge_receipts(
        &self,
        sent_before: Timestamp,
        limit: NonZeroU32,
    ) -> Result<u64, PushStoreError> {
        let deleted = sqlx::query(
            "WITH batch AS MATERIALIZED (
                 SELECT ticket_id FROM push_pending_receipts
                 WHERE sent_at < $1
                 ORDER BY sent_at, ticket_id
                 LIMIT $2
                 FOR UPDATE SKIP LOCKED
             )
             DELETE FROM push_pending_receipts WHERE ticket_id IN (SELECT ticket_id FROM batch)",
        )
        .bind(sent_before.to_sqlx())
        .bind(i64::from(limit.get()))
        .execute(&self.pool)
        .await
        .map_err(PushStoreError::internal)?
        .rows_affected();
        Ok(deleted)
    }
}

impl PendingReceiptStore for PostgresPendingReceiptStore {
    fn record(
        &self,
        receipts: Vec<PendingReceipt>,
        due_at: Timestamp,
    ) -> impl Future<Output = Result<u64, PushStoreError>> + Send {
        self.insert_receipts(receipts, due_at)
    }

    fn take_due(
        &self,
        now: Timestamp,
        retry_at: Timestamp,
        limit: NonZeroU32,
    ) -> impl Future<Output = Result<Vec<PendingReceipt>, PushStoreError>> + Send {
        self.take_due_receipts(now, retry_at, limit)
    }

    fn delete(
        &self,
        tickets: Vec<PushTicketId>,
    ) -> impl Future<Output = Result<u64, PushStoreError>> + Send {
        self.delete_receipts(tickets)
    }

    fn purge(
        &self,
        sent_before: Timestamp,
        limit: NonZeroU32,
    ) -> impl Future<Output = Result<u64, PushStoreError>> + Send {
        self.purge_receipts(sent_before, limit)
    }

    async fn erase_owner(&self, owner_id: Uuid) -> Result<u64, PushStoreError> {
        erase_owner_pending_receipts(&self.pool, owner_id)
            .await
            .map_err(PushStoreError::internal)
    }
}

/// Deletes every pending ticket of one owner and returns how many rows went.
///
/// Call it with [`erase_owner_push_devices`] in one `READ COMMITTED` transaction, so that a
/// running send cannot store another one.
///
/// Delete the owner row after these calls, not before. A claim, ticket or registration that is
/// being stored holds the lock they wait for and waits for the owner row itself, so PostgreSQL
/// would end one of the two with a deadlock error.
///
/// Products whose owner foreign key uses `ON DELETE CASCADE` get this for free.
/// Call it inside the product's erasure transaction when the owner row is kept
/// or no foreign key exists.
///
/// Pass `&PgPool`, or `&mut PgConnection` such as `&mut *transaction`. sqlx does not see a
/// transaction opened with a plain `BEGIN` statement, and this call would commit it.
///
/// # Errors
///
/// Returns any database error unchanged.
pub async fn erase_owner_pending_receipts<D>(
    database: D,
    owner_id: Uuid,
) -> Result<u64, sqlx::Error>
where
    D: ErasureDatabase,
{
    database
        .erase_rows(
            "DELETE FROM push_pending_receipts WHERE owner_id = $1",
            owner_id,
        )
        .await
}

async fn lock_owner(connection: &mut PgConnection, owner_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1 || $2::text, 0))")
        .bind(OWNER_LOCK_NAMESPACE)
        .bind(owner_id)
        .execute(connection)
        .await?;
    Ok(())
}

/// A foreign key to the owner refuses a row whose owner was erased while it was written.
fn unless_owner_is_gone(stored: Result<u64, sqlx::Error>) -> Result<u64, PushStoreError> {
    match stored {
        Err(sqlx::Error::Database(error)) if error.is_foreign_key_violation() => Ok(0),
        stored => stored.map_err(PushStoreError::internal),
    }
}

async fn delete_owned<'e, E>(
    executor: E,
    owner_id: Uuid,
    token: &DeviceToken,
) -> Result<u64, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let deleted = sqlx::query("DELETE FROM push_devices WHERE owner_id = $1 AND token = $2")
        .bind(owner_id)
        .bind(token.expose())
        .execute(executor)
        .await?
        .rows_affected();
    Ok(deleted)
}

async fn stored_owner(
    connection: &mut PgConnection,
    token: &DeviceToken,
) -> Result<Option<(Uuid, Option<Vec<u8>>)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT owner_id, install_secret_hash FROM push_devices WHERE token = $1 FOR UPDATE",
    )
    .bind(token.expose())
    .fetch_optional(connection)
    .await
}

/// Returns `false` when a concurrent registration of another owner took the token first.
async fn upsert_device<'e, E>(
    executor: E,
    registration: &DeviceRegistration,
    digest: Option<&[u8]>,
) -> Result<bool, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let written = sqlx::query(
        "INSERT INTO push_devices
             (token, owner_id, platform, time_zone, created_at, last_registered_at,
              install_secret_hash)
         VALUES ($1, $2, $3, $4, $5, $5, $6)
         ON CONFLICT (token) DO UPDATE SET
             install_secret_hash = COALESCE(EXCLUDED.install_secret_hash,
                 CASE WHEN push_devices.owner_id = EXCLUDED.owner_id
                     THEN push_devices.install_secret_hash END),
             platform = EXCLUDED.platform,
             time_zone = EXCLUDED.time_zone,
             created_at = CASE WHEN push_devices.owner_id = EXCLUDED.owner_id
                 THEN push_devices.created_at ELSE EXCLUDED.created_at END,
             last_registered_at = CASE WHEN push_devices.owner_id = EXCLUDED.owner_id
                 THEN GREATEST(push_devices.last_registered_at, EXCLUDED.last_registered_at)
                 ELSE EXCLUDED.last_registered_at END,
             owner_id = EXCLUDED.owner_id
         WHERE push_devices.owner_id = EXCLUDED.owner_id
             OR push_devices.install_secret_hash IS NULL
             OR push_devices.install_secret_hash = EXCLUDED.install_secret_hash",
    )
    .bind(registration.token.expose())
    .bind(registration.owner_id)
    .bind(registration.platform.as_str())
    .bind(registration.time_zone.as_ref().map(DeviceTimeZone::as_str))
    .bind(registration.registered_at.to_sqlx())
    .bind(digest)
    .execute(executor)
    .await?
    .rows_affected();
    Ok(written == 1)
}

async fn evict_over_cap(
    connection: &mut PgConnection,
    owner_id: Uuid,
    kept: &DeviceToken,
    devices_per_owner: NonZeroU32,
) -> Result<u64, sqlx::Error> {
    let others_kept = i64::from(devices_per_owner.get()) - 1;
    let evicted = sqlx::query(
        "DELETE FROM push_devices WHERE owner_id = $1 AND token IN (
             SELECT token FROM push_devices
             WHERE owner_id = $1 AND token <> $2
             ORDER BY last_registered_at DESC, created_at DESC, token DESC
             OFFSET $3
         )",
    )
    .bind(owner_id)
    .bind(kept.expose())
    .bind(others_kept)
    .execute(connection)
    .await?
    .rows_affected();
    Ok(evicted)
}

fn pending_receipt(row: &PgRow) -> Result<PendingReceipt, PushStoreError> {
    let ticket: String = row.try_get("ticket_id").map_err(PushStoreError::internal)?;
    let token: String = row.try_get("token").map_err(PushStoreError::internal)?;
    Ok(PendingReceipt {
        ticket: PushTicketId::new(ticket).map_err(PushStoreError::internal)?,
        owner_id: row.try_get("owner_id").map_err(PushStoreError::internal)?,
        token: DeviceToken::new(token).map_err(PushStoreError::internal)?,
        sent_at: row
            .try_get::<SqlTimestamp, _>("sent_at")
            .map_err(PushStoreError::internal)?
            .to_jiff(),
    })
}

fn registered_device(row: &PgRow) -> Result<RegisteredDevice, PushStoreError> {
    let token: String = row.try_get("token").map_err(PushStoreError::internal)?;
    let platform: String = row.try_get("platform").map_err(PushStoreError::internal)?;
    let time_zone: Option<String> = row.try_get("time_zone").map_err(PushStoreError::internal)?;
    Ok(RegisteredDevice {
        owner_id: row.try_get("owner_id").map_err(PushStoreError::internal)?,
        token: DeviceToken::new(token).map_err(PushStoreError::internal)?,
        platform: DevicePlatform::parse(&platform)
            .ok_or_else(|| PushStoreError::internal("stored platform is unknown"))?,
        time_zone: time_zone
            .map(DeviceTimeZone::new)
            .transpose()
            .map_err(PushStoreError::internal)?,
        created_at: row
            .try_get::<SqlTimestamp, _>("created_at")
            .map_err(PushStoreError::internal)?
            .to_jiff(),
        last_registered_at: row
            .try_get::<SqlTimestamp, _>("last_registered_at")
            .map_err(PushStoreError::internal)?
            .to_jiff(),
    })
}
