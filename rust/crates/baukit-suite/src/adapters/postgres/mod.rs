use crate::domain::*;
use crate::ports::*;
pub use crate::{
    SUITE_DATA_KEYS_MIGRATION_SQL, SUITE_DATA_KEYS_VALIDATE_MIGRATION_SQL,
    SUITE_DELIVERY_PROBES_MIGRATION_SQL, SUITE_LINK_DATA_KEY_INDEX_MIGRATION_SQL,
    SUITE_LINK_WITHHELD_MIGRATION_SQL, SUITE_LOCK_ORDER_MIGRATION_SQL, SUITE_MIGRATION_SQL,
    SUITE_RECORD_IDS_MIGRATION_SQL, SUITE_REQUEST_SECRET_DATA_KEY_INDEX_MIGRATION_SQL,
    SUITE_REQUEST_VERIFIER_DATA_KEY_INDEX_MIGRATION_SQL, SUITE_RUNTIME_MIGRATION_SQL,
    SUITE_VALIDATE_LINK_CHECKS_MIGRATION_SQL,
};
use baukit_core::error_text::database_error_without_values;
use jiff::Timestamp;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

mod cleanup;
mod codes;
mod delivery;
mod erasure;
mod lease;
mod lent;
mod links;
pub(crate) use lent::{lend, take_back, warn_of};
pub(crate) use links::links_for_erasure;
mod outbox;
mod probe;
mod requests;
use requests::replay_retry_after_seconds as replay_retry_after;
#[cfg(feature = "runtime")]
mod secret_rows;
pub use erasure::{PostgresSuiteErasure, SuiteErasureOwnerLookup};
#[cfg(feature = "runtime")]
pub use secret_rows::{SUITE_SECRET_RING, SuiteSecretKind, SuiteSecretRows};
mod rows;
pub use outbox::PostgresSuiteEventOutbox;

const DATA_KEY_CONSTRAINTS: [&str; 3] = [
    "suite_links_secret_data_key",
    "suite_link_requests_verifier_data_key",
    "suite_link_requests_secret_data_key",
];

pub type SuiteTransaction = Transaction<'static, Postgres>;

#[derive(Clone)]
pub struct PostgresSuiteLinkStore {
    pool: PgPool,
}
impl PostgresSuiteLinkStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}
pub(crate) fn storage(e: impl std::fmt::Display + std::any::Any) -> SuiteStoreError {
    let error = &e as &dyn std::any::Any;
    let database = error.downcast_ref::<sqlx::Error>().or_else(|| {
        match error.downcast_ref::<baukit_jobs::StoreError>() {
            Some(baukit_jobs::StoreError::Database(error)) => Some(error),
            _ => None,
        }
    });
    let outage = database.filter(|error| baukit_jobs::is_database_outage(error));
    let text = database.map_or_else(|| e.to_string(), database_error_without_values);
    let database = database.and_then(sqlx::Error::as_database_error);
    if database.is_some_and(|error| {
        error.is_foreign_key_violation()
            && error
                .constraint()
                .is_some_and(|name| DATA_KEY_CONSTRAINTS.contains(&name))
    }) {
        return SuiteStoreError::DataKeyGone;
    }
    if database
        .and_then(|error| error.code())
        .is_some_and(|code| matches!(code.as_ref(), "57014" | "55P03"))
    {
        return SuiteStoreError::Timeout;
    }
    if outage.is_some() {
        return SuiteStoreError::Unavailable(text);
    }
    if matches!(
        error.downcast_ref::<sqlx::Error>(),
        Some(
            sqlx::Error::Decode(_)
                | sqlx::Error::ColumnDecode { .. }
                | sqlx::Error::ColumnNotFound(_)
                | sqlx::Error::ColumnIndexOutOfBounds { .. }
        )
    ) {
        return invalid(text);
    }
    if let Some(
        error @ (baukit_jobs::StoreError::InvalidData(_)
        | baukit_jobs::StoreError::Database(
            sqlx::Error::Decode(_) | sqlx::Error::ColumnDecode { .. },
        )),
    ) = error.downcast_ref::<baukit_jobs::StoreError>()
    {
        return invalid(error.without_values());
    }
    SuiteStoreError::Storage(text)
}
/// Gives a product port or a wrapper of `SuiteApi` the classification of the suite store.
impl From<sqlx::Error> for SuiteStoreError {
    fn from(error: sqlx::Error) -> Self {
        storage(error)
    }
}
pub(crate) fn invalid(e: impl std::fmt::Display) -> SuiteStoreError {
    SuiteStoreError::InvalidData(e.to_string())
}
fn changed(count: u64) -> Result<(), SuiteStoreError> {
    if count == 1 {
        Ok(())
    } else {
        Err(SuiteStoreError::NotFound)
    }
}

impl SuiteLinkStore for PostgresSuiteLinkStore {
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn begin_transaction(&self) -> Result<SuiteTransaction, SuiteStoreError> {
        baukit_erasure::begin_fenced_write(&self.pool)
            .await
            .map_err(erasure::refused)
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn begin_system_transaction(&self) -> Result<SuiteTransaction, SuiteStoreError> {
        baukit_erasure::with_system_writes(baukit_erasure::begin_fenced_write(&self.pool))
            .await
            .map_err(erasure::refused)
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn commit_transaction(&self, tx: SuiteTransaction) -> Result<(), SuiteStoreError> {
        tx.commit().await.map_err(storage)
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn create_request_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        r: &LinkRequest,
        now: Timestamp,
    ) -> Result<(), SuiteStoreError> {
        requests::create_in_transaction(tx, r, now).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn find_request_by_state_hash(
        &self,
        hash: [u8; 32],
    ) -> Result<Option<LinkRequest>, SuiteStoreError> {
        requests::find_by_state_hash(self, hash).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn request_for_owner_for_update(
        &self,
        tx: &mut sqlx::PgConnection,
        id: Uuid,
        owner: Uuid,
    ) -> Result<Option<LinkRequest>, SuiteStoreError> {
        requests::for_owner_for_update(tx, id, owner).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn prepare_exchange_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        id: Uuid,
        owner: Uuid,
        exchange: &PreparedExchange,
    ) -> Result<(), SuiteStoreError> {
        requests::prepare_exchange_in_transaction(tx, id, owner, exchange).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn replay_retry_after(
        &self,
        owner: Uuid,
        id: Uuid,
        now: Timestamp,
    ) -> Result<u64, SuiteStoreError> {
        requests::replay_retry_after(self, owner, id, now).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn consume_request_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        id: Uuid,
        owner: Uuid,
        now: Timestamp,
    ) -> Result<(), SuiteStoreError> {
        requests::consume_in_transaction(tx, id, owner, now).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn record_request_link_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        id: Uuid,
        owner: Uuid,
        link: Uuid,
    ) -> Result<(), SuiteStoreError> {
        requests::record_link_in_transaction(tx, id, owner, link).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn create_code_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        c: &LinkCode,
    ) -> Result<(), SuiteStoreError> {
        codes::create_in_transaction(tx, c).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn code_for_update(
        &self,
        tx: &mut sqlx::PgConnection,
        hash: [u8; 32],
    ) -> Result<Option<LinkCode>, SuiteStoreError> {
        codes::for_update(tx, hash).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn link_for_code_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        hash: [u8; 32],
    ) -> Result<Option<SuiteLink>, SuiteStoreError> {
        codes::link_for_code_in_transaction(tx, hash).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn consume_code_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        hash: [u8; 32],
        link: Uuid,
        now: Timestamp,
    ) -> Result<(), SuiteStoreError> {
        codes::consume_in_transaction(tx, hash, link, now).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn lock_ingest_user(
        &self,
        tx: &mut sqlx::PgConnection,
        user_id: Uuid,
    ) -> Result<(), SuiteStoreError> {
        lock_owner(tx, user_id).await?;
        Ok(())
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn link_for_update(
        &self,
        tx: &mut sqlx::PgConnection,
        owner: Uuid,
        id: Uuid,
    ) -> Result<SuiteLink, SuiteStoreError> {
        links::for_update(tx, owner, id).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn active_link_for_update(
        &self,
        tx: &mut sqlx::PgConnection,
        owner: Uuid,
        peer: &str,
    ) -> Result<Option<SuiteLink>, SuiteStoreError> {
        links::active_for_update(tx, owner, peer).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn insert_link_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        l: &SuiteLink,
    ) -> Result<(), SuiteStoreError> {
        links::insert_in_transaction(tx, l).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn revoke_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        owner: Uuid,
        id: Uuid,
        now: Timestamp,
    ) -> Result<(), SuiteStoreError> {
        links::revoke_in_transaction(self, tx, owner, id, now).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn find_link(&self, id: Uuid) -> Result<Option<SuiteLink>, SuiteStoreError> {
        links::find(self, id).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn find_link_for_owner(
        &self,
        id: Uuid,
        owner: Uuid,
    ) -> Result<Option<SuiteLink>, SuiteStoreError> {
        links::find_for_owner(self, id, owner).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn list_links(&self, owner: Uuid) -> Result<Vec<SuiteLink>, SuiteStoreError> {
        links::list(self, owner).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn update_preferences(
        &self,
        owner: Uuid,
        id: Uuid,
        xp: Option<bool>,
        mode: Option<RewardMode>,
        now: Timestamp,
    ) -> Result<SuiteLink, SuiteStoreError> {
        links::update_preferences(self, owner, id, xp, mode, now).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn reenable(
        &self,
        owner: Uuid,
        id: Uuid,
        now: Timestamp,
    ) -> Result<SuiteLink, SuiteStoreError> {
        links::reenable(self, owner, id, now).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn record_delivery(
        &self,
        owner: Uuid,
        id: Uuid,
        action: DeliveryAction,
        now: Timestamp,
    ) -> Result<DeliveryState, SuiteStoreError> {
        delivery::health(self, owner, id, action, now).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn claim_probe(
        &self,
        owner: Uuid,
        id: Uuid,
        now: Timestamp,
    ) -> Result<bool, SuiteStoreError> {
        probe::claim(self, owner, id, now).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn complete_delivery(
        &self,
        owner: Uuid,
        id: Uuid,
        lease: &DeliveryLease,
        now: Timestamp,
    ) -> Result<(), SuiteStoreError> {
        delivery::complete_delivery(self, owner, id, lease, now).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn withhold_delivery(
        &self,
        lease: &DeliveryLease,
        now: Timestamp,
    ) -> Result<(), SuiteStoreError> {
        lease::withhold(self, lease, now).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn inbox_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        id: Uuid,
        event: InboxIdentity<'_>,
    ) -> Result<InboxLookup, SuiteStoreError> {
        delivery::inbox_in_transaction(tx, id, event).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn record_inbound_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        e: &SuiteInboundEvent,
    ) -> Result<(), SuiteStoreError> {
        delivery::record_inbound_in_transaction(self, tx, e).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn record_received_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        owner: Uuid,
        id: Uuid,
        now: Timestamp,
    ) -> Result<(), SuiteStoreError> {
        delivery::record_received_in_transaction(tx, owner, id, now).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn deliveries(
        &self,
        owner: Uuid,
        id: Uuid,
        limit: u32,
    ) -> Result<Vec<SuiteDeliveryRecord>, SuiteStoreError> {
        delivery::deliveries(self, owner, id, limit).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn cleanup(&self, now: Timestamp) -> Result<SuiteCleanupOutcome, SuiteStoreError> {
        cleanup::run(&self.pool, now, cleanup::STATEMENT_LIMIT).await
    }
}

async fn lock_owner(tx: &mut sqlx::PgConnection, owner: Uuid) -> Result<(), SuiteStoreError> {
    erasure::take_owner_lock(tx, owner).await.map_err(storage)
}

async fn try_lock_owner(tx: &mut sqlx::PgConnection, owner: Uuid) -> Result<bool, SuiteStoreError> {
    sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!("baukit_suite.owner:{owner}"))
        .fetch_one(tx)
        .await
        .map_err(storage)
}
