use std::time::Duration;

use crate::domain::{
    ActivePeer, ExchangeRequest, ExchangeResponse, RewardMode, SuiteLink, ValidatedPayload,
};
#[cfg(feature = "postgres")]
use crate::domain::{
    DeliveryAction, DeliveryState, LinkCode, LinkRequest, PreparedExchange, SuiteEvent,
};
use baukit_events::{EventEnvelope, IngestOutcome, IngestOutcomeStatus};
use jiff::Timestamp;
#[cfg(feature = "postgres")]
use jiff::civil::Date;
use thiserror::Error;
use uuid::Uuid;

/// The claimed job attempt a delivery completes. Completion fails once the job
/// was claimed again.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeliveryLease {
    /// Claimed job id.
    pub job_id: Uuid,
    /// Lease owner.
    pub worker_id: String,
    /// Claim number of the job lease, `JobLease::claim`.
    pub claim: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppliedOutcomeStatus {
    Granted,
    NoRule,
    Capped,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AppliedOutcome {
    pub outcome: AppliedOutcomeStatus,
    pub ledger_entry_id: Option<String>,
}

impl From<AppliedOutcome> for IngestOutcome {
    fn from(value: AppliedOutcome) -> Self {
        Self {
            outcome: match value.outcome {
                AppliedOutcomeStatus::Granted => IngestOutcomeStatus::Granted,
                AppliedOutcomeStatus::NoRule => IngestOutcomeStatus::NoRule,
                AppliedOutcomeStatus::Capped => IngestOutcomeStatus::Capped,
            },
            ledger_entry_id: value.ledger_entry_id,
        }
    }
}

#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum SuiteStoreError {
    #[error("suite row is missing")]
    NotFound,
    #[error("suite code is invalid, expired or consumed")]
    CodeInvalid,
    #[error("suite event id conflicts with the stored payload")]
    EventIdConflict,
    #[error("suite replay was requested within the last 24 hours")]
    ReplayTooSoon(u64),
    #[error("suite owner quota is exhausted for {retry_after_seconds} seconds")]
    QuotaExceeded { retry_after_seconds: u64 },
    #[error("suite link is revoked")]
    LinkRevoked,
    #[error("suite link cannot deliver")]
    LinkInactive,
    /// The product refuses the call for this account, for example because a consent is missing. The
    /// link itself is fine. Routes answer 403 `forbidden`.
    #[error("the product refuses the suite call")]
    Refused,
    #[error("invalid suite persistence data: {0}")]
    InvalidData(String),
    #[error("suite payload is invalid: {0}")]
    PayloadInvalid(#[from] crate::domain::PayloadError),
    #[error("suite persistence failed: {0}")]
    Storage(String),
    /// The database serves nobody right now. The same call can succeed later.
    #[error("suite database is down: {0}")]
    Unavailable(String),
    #[error("suite persistence timed out")]
    Timeout,
    /// The foreign key refused a sealed secret, because its data key is gone. The transaction stays
    /// usable, and the caller seals with the current key and writes again.
    #[error("the data key of the suite secret is gone")]
    DataKeyGone,
}
#[cfg(feature = "postgres")]
impl SuiteStoreError {
    pub(crate) fn cause_without_values(&self) -> String {
        match self {
            Self::InvalidData(_) => "invalid suite persistence data".to_owned(),
            Self::PayloadInvalid(error) => payload_cause(error),
            error => baukit_core::error_text::error_without_values(error),
        }
    }
}
#[cfg(feature = "postgres")]
pub(crate) fn payload_cause(error: &crate::domain::PayloadError) -> String {
    format!("suite payload is invalid: {}", error.kind())
}

#[derive(Clone, Debug, PartialEq)]
pub struct SuiteInboundEvent {
    pub link_id: Uuid,
    pub event_id: String,
    pub user_id: Uuid,
    pub event_type: String,
    pub occurred_at: Timestamp,
    pub payload_hash: [u8; 32],
    pub replay: bool,
    pub outcome: AppliedOutcome,
    pub received_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq)]
pub enum InboxLookup {
    New,
    Duplicate(AppliedOutcome),
}

#[derive(Clone, Debug, PartialEq)]
pub struct SuiteDeliveryRecord {
    pub job_id: Uuid,
    pub link_id: Uuid,
    pub event_type: Option<String>,
    pub status: String,
    pub attempt_count: u32,
    pub last_error_code: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SuiteCleanupOutcome {
    pub requests: u64,
    pub codes: u64,
    /// Links deleted 30 days after they were revoked.
    pub revoked_links: u64,
    /// Never-used links revoked in this pass. The peer gets a revoke for each.
    pub unused_links: u64,
    pub terminal_jobs: u64,
}

// One transaction crosses link replacement, inbox, applier and outbox operations.
#[cfg(feature = "postgres")]
pub trait SuiteLinkStore: Send + Sync + 'static {
    /// Opens the transaction for one change. The PostgreSQL adapter opens it with
    /// [`baukit_erasure::begin_fenced_write`]: inside a request scope it answers
    /// [`SuiteStoreError::NotFound`] for an erased profile, and it waits for every other fenced
    /// write of that request. So call the suite services before or after a fenced write of your
    /// own, not while one is open. Outside a request scope it answers [`SuiteStoreError::Storage`].
    fn begin_transaction(
        &self,
    ) -> impl Future<Output = Result<sqlx::Transaction<'static, sqlx::Postgres>, SuiteStoreError>> + Send;
    /// Opens the transaction for a call of a peer server or of the worker, which has no account
    /// session. The PostgreSQL adapter opens it with [`baukit_erasure::with_system_writes`], so
    /// inside a request scope it is [`Self::begin_transaction`]. Never call it for a session route.
    fn begin_system_transaction(
        &self,
    ) -> impl Future<Output = Result<sqlx::Transaction<'static, sqlx::Postgres>, SuiteStoreError>> + Send;
    fn lock_ingest_user(
        &self,
        tx: &mut sqlx::PgConnection,
        user_id: Uuid,
    ) -> impl Future<Output = Result<(), SuiteStoreError>> + Send;
    fn commit_transaction(
        &self,
        tx: sqlx::Transaction<'static, sqlx::Postgres>,
    ) -> impl Future<Output = Result<(), SuiteStoreError>> + Send;
    /// Serializes starts per owner/peer, consumes their open requests, then inserts the new one.
    fn create_request_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        request: &LinkRequest,
        now: Timestamp,
    ) -> impl Future<Output = Result<(), SuiteStoreError>> + Send;
    /// Includes expired/consumed requests; callback lookup never consumes them.
    fn find_request_by_state_hash(
        &self,
        state_hash: [u8; 32],
    ) -> impl Future<Output = Result<Option<LinkRequest>, SuiteStoreError>> + Send;
    /// Locks the row, including completed requests; another owner's row returns None.
    fn request_for_owner_for_update(
        &self,
        tx: &mut sqlx::PgConnection,
        request_id: Uuid,
        owner_id: Uuid,
    ) -> impl Future<Output = Result<Option<LinkRequest>, SuiteStoreError>> + Send;
    fn prepare_exchange_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        request_id: Uuid,
        owner_id: Uuid,
        exchange: &PreparedExchange,
    ) -> impl Future<Output = Result<(), SuiteStoreError>> + Send;
    fn replay_retry_after(
        &self,
        owner_id: Uuid,
        link_id: Uuid,
        now: Timestamp,
    ) -> impl Future<Output = Result<u64, SuiteStoreError>> + Send;
    /// Consumes an unexpired open request after exchange; a non-open row is CodeInvalid.
    fn consume_request_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        request_id: Uuid,
        owner_id: Uuid,
        now: Timestamp,
    ) -> impl Future<Output = Result<(), SuiteStoreError>> + Send;
    /// Records the link with insertion/replay; an open or already linked request is CodeInvalid.
    fn record_request_link_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        request_id: Uuid,
        owner_id: Uuid,
        link_id: Uuid,
    ) -> impl Future<Output = Result<(), SuiteStoreError>> + Send;
    fn create_code_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        code: &LinkCode,
    ) -> impl Future<Output = Result<(), SuiteStoreError>> + Send;
    /// Includes expired/consumed codes so domain validation can distinguish an exchange retry.
    fn code_for_update(
        &self,
        tx: &mut sqlx::PgConnection,
        code_hash: [u8; 32],
    ) -> impl Future<Output = Result<Option<LinkCode>, SuiteStoreError>> + Send;
    /// Reads the link recorded on the locked code, including revoked links.
    fn link_for_code_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        code_hash: [u8; 32],
    ) -> impl Future<Output = Result<Option<SuiteLink>, SuiteStoreError>> + Send;
    /// Consumes an open code and records its link atomically; a non-open row is CodeInvalid.
    fn consume_code_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        code_hash: [u8; 32],
        link_id: Uuid,
        now: Timestamp,
    ) -> impl Future<Output = Result<(), SuiteStoreError>> + Send;
    /// Locks the owner's link row; another owner's id is NotFound.
    fn link_for_update(
        &self,
        tx: &mut sqlx::PgConnection,
        owner_id: Uuid,
        link_id: Uuid,
    ) -> impl Future<Output = Result<SuiteLink, SuiteStoreError>> + Send;
    fn active_link_for_update(
        &self,
        tx: &mut sqlx::PgConnection,
        owner_id: Uuid,
        peer_app: &str,
    ) -> impl Future<Output = Result<Option<SuiteLink>, SuiteStoreError>> + Send;
    fn insert_link_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        link: &SuiteLink,
    ) -> impl Future<Output = Result<(), SuiteStoreError>> + Send;
    fn revoke_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        owner_id: Uuid,
        link_id: Uuid,
        now: Timestamp,
    ) -> impl Future<Output = Result<(), SuiteStoreError>> + Send;
    /// Unscoped lookup for peer-authenticated ingest and background delivery. User-facing reads
    /// use `find_link_for_owner`.
    fn find_link(
        &self,
        link_id: Uuid,
    ) -> impl Future<Output = Result<Option<SuiteLink>, SuiteStoreError>> + Send;
    fn find_link_for_owner(
        &self,
        link_id: Uuid,
        owner_id: Uuid,
    ) -> impl Future<Output = Result<Option<SuiteLink>, SuiteStoreError>> + Send;
    fn list_links(
        &self,
        owner_id: Uuid,
    ) -> impl Future<Output = Result<Vec<SuiteLink>, SuiteStoreError>> + Send;
    fn update_preferences(
        &self,
        owner_id: Uuid,
        link_id: Uuid,
        share_xp: Option<bool>,
        reward_mode: Option<RewardMode>,
        now: Timestamp,
    ) -> impl Future<Output = Result<SuiteLink, SuiteStoreError>> + Send;
    fn reenable(
        &self,
        owner_id: Uuid,
        link_id: Uuid,
        now: Timestamp,
    ) -> impl Future<Output = Result<SuiteLink, SuiteStoreError>> + Send;
    /// Stores the link state of [`crate::domain::after_delivery`]. For a deferred probe, `now` is the
    /// time of its claim, and the probe is due again.
    fn record_delivery(
        &self,
        owner_id: Uuid,
        link_id: Uuid,
        action: DeliveryAction,
        now: Timestamp,
    ) -> impl Future<Output = Result<DeliveryState, SuiteStoreError>> + Send;
    /// Claims the probe of a disabled link before the peer call, when it is due or when the last
    /// claim has had no result for [`crate::domain::SUITE_PROBE_RESULT_WAIT`]. Returns `false`
    /// otherwise, for example when another worker claimed it.
    fn claim_probe(
        &self,
        owner_id: Uuid,
        link_id: Uuid,
        now: Timestamp,
    ) -> impl Future<Output = Result<bool, SuiteStoreError>> + Send;
    fn complete_delivery(
        &self,
        owner_id: Uuid,
        link_id: Uuid,
        lease: &DeliveryLease,
        now: Timestamp,
    ) -> impl Future<Output = Result<(), SuiteStoreError>> + Send;
    /// Finishes the leased job without a delivery and stores
    /// [`crate::domain::SUITE_DELIVERY_WITHHELD`] on its row, in one transaction. The link's status
    /// and health stay unchanged. A store whose `cleanup` deletes unused links also records on the
    /// link that an event was withheld, because such a link is not unused.
    fn withhold_delivery(
        &self,
        lease: &DeliveryLease,
        now: Timestamp,
    ) -> impl Future<Output = Result<(), SuiteStoreError>> + Send;
    /// `EventIdConflict` when a stored event with this id differs in payload hash,
    /// event type or occurrence time.
    fn inbox_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        link_id: Uuid,
        event: InboxIdentity<'_>,
    ) -> impl Future<Output = Result<InboxLookup, SuiteStoreError>> + Send;
    /// Stores the outcome and updates the link's last_received_at in this transaction.
    fn record_inbound_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        event: &SuiteInboundEvent,
    ) -> impl Future<Output = Result<(), SuiteStoreError>> + Send;
    /// Updates last_received_at for a protocol test without writing an inbox row.
    fn record_received_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        owner_id: Uuid,
        link_id: Uuid,
        received_at: Timestamp,
    ) -> impl Future<Output = Result<(), SuiteStoreError>> + Send;
    fn deliveries(
        &self,
        owner_id: Uuid,
        link_id: Uuid,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<SuiteDeliveryRecord>, SuiteStoreError>> + Send;
    fn cleanup(
        &self,
        now: Timestamp,
    ) -> impl Future<Output = Result<SuiteCleanupOutcome, SuiteStoreError>> + Send;
}

#[cfg(feature = "postgres")]
pub trait SuiteEventOutbox: Send + Sync + 'static {
    /// Call before locking product rows to serialize domain writes with ingest and erasure.
    fn lock_owner_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        owner_id: Uuid,
    ) -> impl Future<Output = Result<(), SuiteStoreError>> + Send;
    fn enqueue_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        owner_id: Uuid,
        events: &[SuiteEvent],
    ) -> impl Future<Output = Result<u64, SuiteStoreError>> + Send;
    fn enqueue_revoke_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        link_id: Uuid,
    ) -> impl Future<Output = Result<(), SuiteStoreError>> + Send;
    fn enqueue_replay_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        owner_id: Uuid,
        link_id: Uuid,
        since: Date,
        requested_at: Timestamp,
        events: &[SuiteEvent],
    ) -> impl Future<Output = Result<u64, SuiteStoreError>> + Send;
    fn enqueue_test_in_transaction(
        &self,
        tx: &mut sqlx::PgConnection,
        owner_id: Uuid,
        link_id: Uuid,
        event: &SuiteEvent,
    ) -> impl Future<Output = Result<(), SuiteStoreError>> + Send;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SuitePeerResponse {
    pub status: u16,
    pub retry_after: Option<Duration>,
}

#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum SuitePeerError {
    #[error("suite peer timed out")]
    Timeout,
    #[error("suite peer transport failed")]
    Transport,
    #[error("suite peer DNS lookup failed")]
    Dns,
    #[error("suite peer rejected the request with status {status}: {code}")]
    Rejected { status: u16, code: String },
    #[error("suite peer returned an invalid response")]
    InvalidResponse,
    /// The egress breaker is open or the peer's concurrency limit is full;
    /// the request was not sent.
    #[error("suite peer call deferred for {retry_after:?}")]
    Deferred { retry_after: std::time::Duration },
}

/// What a stored inbound event must match to count as a duplicate.
#[derive(Clone, Copy, Debug)]
pub struct InboxIdentity<'a> {
    pub event_id: &'a str,
    pub event_type: &'a str,
    pub occurred_at: Timestamp,
    pub payload_hash: [u8; 32],
}

pub struct SuiteSignedCall<'a> {
    pub remote_link_id: Uuid,
    pub delivery_id: &'a str,
    pub timestamp: i64,
    pub source_app: &'a str,
    pub secret: &'a [u8],
    pub body: &'a [u8],
    pub replay: bool,
}

pub trait SuitePeerClient: Send + Sync + 'static {
    fn exchange(
        &self,
        peer: &ActivePeer,
        request: &ExchangeRequest,
    ) -> impl Future<Output = Result<ExchangeResponse, SuitePeerError>> + Send;
    fn revoke(
        &self,
        peer: &ActivePeer,
        call: SuiteSignedCall<'_>,
    ) -> impl Future<Output = Result<SuitePeerResponse, SuitePeerError>> + Send;
    fn deliver(
        &self,
        peer: &ActivePeer,
        call: SuiteSignedCall<'_>,
    ) -> impl Future<Output = Result<SuitePeerResponse, SuitePeerError>> + Send;
}

/// Ingest takes the owner advisory lock, calls `lock_owner`, then locks the link.
#[cfg(feature = "postgres")]
pub trait SuiteEventApplier: Send + Sync + 'static {
    /// Lock the product owner row here, before ingest locks suite links.
    fn lock_owner(
        &self,
        _tx: &mut sqlx::PgConnection,
        _owner: Uuid,
    ) -> impl Future<Output = Result<(), SuiteStoreError>> + Send {
        async move { Ok(()) }
    }
    /// Return `SuiteStoreError::PayloadInvalid` for typed payload rejection.
    /// Return `AppliedOutcomeStatus::Capped` for a permanent owner cap and
    /// `SuiteStoreError::QuotaExceeded` for a quota that resets. `SuiteStoreError::Refused` answers 403,
    /// after which the peer sends no more events until the person enables the link again.
    fn apply(
        &self,
        tx: &mut sqlx::PgConnection,
        event: SuiteApplyEvent<'_>,
    ) -> impl Future<Output = Result<AppliedOutcome, SuiteStoreError>> + Send;
}

#[derive(Clone, Copy)]
pub struct SuiteApplyEvent<'a> {
    pub owner_id: Uuid,
    pub link: &'a SuiteLink,
    pub envelope: &'a EventEnvelope,
    pub payload: &'a ValidatedPayload,
    pub reward_mode: RewardMode,
    /// SHA-256 of canonical payload JSON with sorted keys and compact encoding.
    /// Provider history hashes the same bytes.
    pub payload_hash: [u8; 32],
    pub replay: bool,
    pub received_at: Timestamp,
}

pub trait SuiteProfileRevoker: Send + Sync + 'static {
    fn revoke_before_erasure(&self, links: &[SuiteLink]) -> impl Future<Output = ()> + Send;
}

pub trait SuiteErasureLinks: Send + Sync + 'static {
    fn links_for_erasure(
        &self,
        subject: &str,
    ) -> impl Future<Output = Result<Vec<SuiteLink>, SuiteStoreError>> + Send;
}

pub trait SuiteErasureNotifier: Send + Sync + 'static {
    fn notify_before_erasure(&self, subject: &str) -> impl Future<Output = ()> + Send;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_applied_outcomes_can_be_converted_to_ingest_responses() {
        for (outcome, ledger_entry_id, expected) in [
            (
                AppliedOutcomeStatus::Granted,
                Some("ledger-1".to_owned()),
                IngestOutcomeStatus::Granted,
            ),
            (
                AppliedOutcomeStatus::NoRule,
                None,
                IngestOutcomeStatus::NoRule,
            ),
            (
                AppliedOutcomeStatus::Capped,
                None,
                IngestOutcomeStatus::Capped,
            ),
        ] {
            let response: IngestOutcome = AppliedOutcome {
                outcome,
                ledger_entry_id: ledger_entry_id.clone(),
            }
            .into();
            assert_eq!(response.outcome, expected);
            assert_eq!(response.ledger_entry_id, ledger_entry_id);
        }
    }
}

/// Reads historical product events. Reuse the product's live event builders.
#[cfg(feature = "postgres")]
pub trait SuiteReplaySource: Send + Sync + 'static {
    fn replay_since(
        &self,
        connection: &mut sqlx::PgConnection,
        owner_id: Uuid,
        since: Date,
    ) -> impl Future<Output = Result<Vec<SuiteEvent>, SuiteStoreError>> + Send;
}

/// Looks up the product's stable outbound subject and current display name.
#[cfg(feature = "postgres")]
pub trait SuiteIdentitySource: Send + Sync + 'static {
    fn identity(
        &self,
        owner_id: Uuid,
    ) -> impl Future<Output = Result<SuiteIdentity, SuiteStoreError>> + Send;
    /// Uses the caller's connection during emission, without acquiring another pool connection.
    fn identity_in_transaction(
        &self,
        connection: &mut sqlx::PgConnection,
        owner_id: Uuid,
    ) -> impl Future<Output = Result<SuiteIdentity, SuiteStoreError>> + Send;
}

#[derive(Clone, Debug)]
pub struct SuiteIdentity {
    pub subject: String,
    pub display_name: Option<String>,
}
