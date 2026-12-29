use crate::error_codes::SuiteErrorCode;
use crate::metric_names::{SUITE_DELIVERIES_TOTAL, SUITE_EVENTS_INGESTED_TOTAL};
use std::{sync::Arc, time::Duration};

use crate::domain::*;
use crate::ports::*;
use baukit_core::clock::Clock;
use baukit_core::error_text::error_without_values;
use baukit_core::rng::SecretRng;
use baukit_credential_vault::managed::{ManagedKeyError, ManagedKeys, PostgresKeyRingStore};
use baukit_events::IngestOutcome;
use baukit_ratelimit::{Quota, RateLimitStore};
use baukit_telemetry::MetricLabel;
use jiff::{Timestamp, civil::Date};
use thiserror::Error;
use uuid::Uuid;

use super::types::*;
use crate::secrets::{LINK_SECRET, SuiteSecrets};

#[path = "delivery.rs"]
mod delivery;
#[path = "erasure.rs"]
mod erasure;
#[path = "ingest.rs"]
mod ingest;
#[path = "link.rs"]
mod link;
#[path = "link_trace.rs"]
pub(crate) mod link_trace;
pub use delivery::SuiteDeliveryService;
pub use erasure::{SuiteErasureNotificationService, erase_with_suite};
pub use ingest::{IngestResult, NoSuiteApplier, SignedHeaders, SuiteIngestService};
pub use link::SuiteLinkService;
pub use link_trace::{SuiteLinkTrace, SuiteLinkTraceError};

#[derive(Debug, Error)]
pub enum SuiteServiceError {
    #[error(transparent)]
    Protocol(#[from] LinkProtocolError),
    #[error(transparent)]
    Store(#[from] SuiteStoreError),
    #[error("suite signature is invalid")]
    SignatureInvalid,
    #[error("suite link has been revoked")]
    LinkRevoked,
    #[error("suite payload is invalid")]
    PayloadInvalid,
    #[error("replay date must be between {earliest} and {latest}")]
    ReplayWindow { earliest: Date, latest: Date },
    #[error("suite event applier is unavailable")]
    Unavailable,
    #[error("suite link cannot deliver")]
    LinkInactive,
    #[error("suite event is invalid: {0}")]
    Inbound(#[from] InboundValidationError),
    #[error("suite peer is unreachable")]
    PeerUnreachable,
    #[error("suite request rate exceeded")]
    RateLimited(u64),
    #[error("suite credentials could not be processed")]
    Cipher,
    #[error("suite data keys are unavailable")]
    Keys(#[from] ManagedKeyError),
    #[error("suite rate limiter is unavailable")]
    RateLimiter,
}
fn limiter_failed(error: &(dyn std::error::Error + 'static)) -> SuiteServiceError {
    tracing::warn!(
        error = baukit_core::error_text::error_without_values(error),
        "suite rate limiter failed"
    );
    SuiteServiceError::RateLimiter
}
impl SuiteServiceError {
    pub fn code(&self) -> &'static str {
        self.error_code().as_str()
    }
    fn error_code(&self) -> SuiteErrorCode {
        match self {
            Self::Protocol(e) => e.error_code(),
            Self::SignatureInvalid => SuiteErrorCode::SuiteSignatureInvalid,
            Self::LinkRevoked => SuiteErrorCode::SuiteLinkRevoked,
            Self::ReplayWindow { .. } => SuiteErrorCode::SuiteReplayWindow,
            Self::PayloadInvalid | Self::Store(SuiteStoreError::PayloadInvalid(_)) => {
                SuiteErrorCode::SuitePayloadInvalid
            }
            Self::Inbound(e) => e.error_code(),
            Self::PeerUnreachable => SuiteErrorCode::SuitePeerUnreachable,
            Self::RateLimited(_) => SuiteErrorCode::RateLimited,
            Self::Store(SuiteStoreError::NotFound) => SuiteErrorCode::NotFound,
            Self::Store(SuiteStoreError::CodeInvalid) => SuiteErrorCode::SuiteCodeInvalid,
            Self::Store(SuiteStoreError::EventIdConflict) => SuiteErrorCode::SuiteEventIdConflict,
            Self::Store(SuiteStoreError::ReplayTooSoon(_)) => SuiteErrorCode::SuiteReplayThrottled,
            Self::Store(SuiteStoreError::QuotaExceeded { .. }) => {
                SuiteErrorCode::SuiteQuotaExceeded
            }
            Self::Store(SuiteStoreError::InvalidData(_)) => SuiteErrorCode::InternalError,
            Self::Unavailable
            | Self::RateLimiter
            | Self::Store(SuiteStoreError::Unavailable(_) | SuiteStoreError::Timeout) => {
                SuiteErrorCode::SuiteUnavailable
            }
            Self::Keys(_) if self.is_database_outage() => SuiteErrorCode::SuiteUnavailable,
            Self::LinkInactive | Self::Store(SuiteStoreError::LinkInactive) => {
                SuiteErrorCode::SuiteLinkInactive
            }
            Self::Store(SuiteStoreError::Refused) => SuiteErrorCode::Forbidden,
            Self::Store(SuiteStoreError::LinkRevoked) => SuiteErrorCode::SuiteLinkRevoked,
            Self::Cipher
            | Self::Keys(_)
            | Self::Store(SuiteStoreError::Storage(_) | SuiteStoreError::DataKeyGone) => {
                SuiteErrorCode::InternalError
            }
        }
    }
    pub(crate) fn cause_without_values(&self) -> String {
        match self {
            Self::Store(error) => error.cause_without_values(),
            Self::Inbound(InboundValidationError::Payload(error)) => payload_cause(error),
            error => error_without_values(error),
        }
    }
    /// Whether the database serves nobody right now, so every route of the service fails.
    pub(crate) fn is_database_outage(&self) -> bool {
        match self {
            Self::Store(SuiteStoreError::Unavailable(_)) => true,
            Self::Keys(ManagedKeyError::Storage(source)) => {
                source
                    .downcast_ref()
                    .is_some_and(baukit_jobs::is_database_outage)
                    || matches!(source.downcast_ref(), Some(SuiteStoreError::Unavailable(_)))
            }
            _ => false,
        }
    }
}
/// The concrete port types one suite deployment uses. The composition root implements it once.
pub trait SuitePorts: Send + Sync + 'static {
    type Store: SuiteLinkStore;
    type Outbox: SuiteEventOutbox;
    type Peer: SuitePeerClient;
    type Limiter: RateLimitStore;
    type Replay: SuiteReplaySource;
    type Identities: SuiteIdentitySource;
    /// Time of link views, revocations and deliveries.
    type Clock: Clock;
    /// Source of link secrets, OAuth states and PKCE verifiers.
    type SecretRng: SecretRng;
}

pub struct SuiteContext<P: SuitePorts> {
    pub registry: Arc<PeerRegistry>,
    pub store: Arc<P::Store>,
    pub outbox: Arc<P::Outbox>,
    pub peer: Arc<P::Peer>,
    pub limiter: P::Limiter,
    pub catalog: Arc<PayloadCatalog>,
    pub replay: Arc<P::Replay>,
    pub identities: Arc<P::Identities>,
    pub clock: Arc<P::Clock>,
    pub secret_rng: Arc<P::SecretRng>,
    secrets: SuiteSecrets,
    link_trace: SuiteLinkTrace,
    pub initial_replay_days: u32,
    pub share_xp: bool,
}
impl<P: SuitePorts> Clone for SuiteContext<P>
where
    P::Limiter: Clone,
{
    fn clone(&self) -> Self {
        Self {
            registry: Arc::clone(&self.registry),
            store: Arc::clone(&self.store),
            outbox: Arc::clone(&self.outbox),
            peer: Arc::clone(&self.peer),
            limiter: self.limiter.clone(),
            catalog: Arc::clone(&self.catalog),
            replay: Arc::clone(&self.replay),
            identities: Arc::clone(&self.identities),
            clock: Arc::clone(&self.clock),
            secret_rng: Arc::clone(&self.secret_rng),
            secrets: self.secrets.clone(),
            link_trace: self.link_trace.clone(),
            initial_replay_days: self.initial_replay_days,
            share_xp: self.share_xp,
        }
    }
}
impl<P: SuitePorts> SuiteContext<P> {
    pub fn new(
        registry: Arc<PeerRegistry>,
        catalog: Arc<PayloadCatalog>,
        dependencies: SuiteDependencies<P>,
        config: SuiteServiceConfig,
    ) -> Self {
        metrics::describe_counter!(
            SUITE_DELIVERIES_TOTAL,
            "Suite peer delivery attempts by outcome"
        );
        metrics::describe_counter!(
            SUITE_EVENTS_INGESTED_TOTAL,
            "Suite event ingestion by outcome"
        );
        for outcome in [
            "delivered",
            "retry",
            "deferred",
            "rejected",
            "unauthorized",
            "revoked",
            "disabled",
            "withheld",
        ] {
            let outcome = MetricLabel::fixed(outcome);
            metrics::counter!(SUITE_DELIVERIES_TOTAL, "outcome" => outcome.as_label()).increment(0);
        }
        for outcome in [
            "granted",
            "no_rule",
            "capped",
            "duplicate",
            "rejected",
            "unauthorized",
        ] {
            let outcome = MetricLabel::fixed(outcome);
            metrics::counter!(SUITE_EVENTS_INGESTED_TOTAL, "outcome" => outcome.as_label())
                .increment(0);
        }
        Self {
            registry,
            catalog,
            store: dependencies.store,
            outbox: dependencies.outbox,
            peer: dependencies.peer,
            limiter: dependencies.limiter,
            replay: dependencies.replay,
            identities: dependencies.identities,
            clock: Arc::new(dependencies.clock),
            secret_rng: Arc::new(dependencies.secret_rng),
            secrets: SuiteSecrets::new(config.keys),
            link_trace: SuiteLinkTrace::disabled(),
            initial_replay_days: config.initial_replay_days,
            share_xp: config.share_xp,
        }
    }
    /// Writes SuiteLink trace events in a trace build.
    #[must_use]
    pub fn with_link_trace(self, link_trace: SuiteLinkTrace) -> Self {
        Self { link_trace, ..self }
    }
    /// Opens the secret of `link`, and reads the link again when its key is gone.
    async fn link_secret(&self, link: &SuiteLink) -> Result<Vec<u8>, SuiteServiceError> {
        if let Some(secret) = self
            .secrets
            .open(link.id, LINK_SECRET, &link.secret)
            .await?
        {
            return Ok(secret);
        }
        let link = self
            .store
            .find_link(link.id)
            .await?
            .ok_or(SuiteStoreError::NotFound)?;
        self.secrets
            .open(link.id, LINK_SECRET, &link.secret)
            .await?
            .ok_or(SuiteServiceError::Cipher)
    }
    async fn limit(&self, key: &str, count: u32) -> Result<(), SuiteServiceError> {
        let quota = Quota::new(
            u64::from(count),
            Duration::from_secs(SUITE_RATE_WINDOW_SECONDS),
            0,
        )
        .map_err(|error| limiter_failed(&error))?;
        let decision = self
            .limiter
            .check_and_consume(key, quota)
            .await
            .map_err(|error| limiter_failed(&error))?;
        if decision.allowed {
            Ok(())
        } else {
            Err(SuiteServiceError::RateLimited(
                decision
                    .retry_after
                    .as_secs()
                    .saturating_add(u64::from(decision.retry_after.subsec_nanos() > 0)),
            ))
        }
    }
    fn active_peer(&self, id: &str) -> Result<&ActivePeer, SuiteServiceError> {
        self.registry.active_peer(id).ok_or_else(|| {
            if self.registry.standalone() {
                LinkProtocolError::Disabled.into()
            } else {
                LinkProtocolError::PeerUnknown.into()
            }
        })
    }
}
pub struct SuiteDependencies<P: SuitePorts> {
    pub store: Arc<P::Store>,
    pub outbox: Arc<P::Outbox>,
    pub peer: Arc<P::Peer>,
    pub limiter: P::Limiter,
    pub replay: Arc<P::Replay>,
    pub identities: Arc<P::Identities>,
    pub clock: P::Clock,
    pub secret_rng: P::SecretRng,
}

pub struct SuiteServiceConfig {
    /// Keys of the suite ring. `None` without configured peers.
    pub keys: Option<ManagedKeys<PostgresKeyRingStore>>,
    pub initial_replay_days: u32,
    pub share_xp: bool,
}

/// Read-only suite service port. The owner comes from a verified product identity.
pub trait SuiteLinksRead: Send + Sync + 'static {
    fn list(
        &self,
        owner: Uuid,
    ) -> impl Future<Output = Result<Vec<SuiteLink>, SuiteServiceError>> + Send;
}

impl<P: SuitePorts> SuiteLinksRead for SuiteLinkService<P> {
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn list(&self, owner: Uuid) -> Result<Vec<SuiteLink>, SuiteServiceError> {
        SuiteLinkService::list(self, owner).await
    }
}

pub trait SuiteApi: Send + Sync + 'static {
    fn peers(
        &self,
        user: Uuid,
    ) -> impl Future<Output = Result<Vec<SuitePeerView>, SuiteServiceError>> + Send;
    fn start(
        &self,
        user: SuiteUser,
        input: LinkStartRequest,
        now: Timestamp,
    ) -> impl Future<Output = Result<LinkStartResponse, SuiteServiceError>> + Send;
    fn callback(
        &self,
        input: LinkCallbackQuery,
        now: Timestamp,
    ) -> impl Future<Output = Result<CallbackRedirect, SuiteServiceError>> + Send;
    fn complete(
        &self,
        user: SuiteUser,
        id: Uuid,
        code: String,
        now: Timestamp,
    ) -> impl Future<Output = Result<SuiteLinkView, SuiteServiceError>> + Send;
    fn preview(
        &self,
        user: SuiteUser,
        client: String,
        hint: Option<String>,
        hint_domain: Option<String>,
    ) -> impl Future<Output = Result<AuthorizationPreview, SuiteServiceError>> + Send;
    fn authorize(
        &self,
        user: SuiteUser,
        input: AuthorizationRequest,
        now: Timestamp,
    ) -> impl Future<Output = Result<AuthorizationResponse, SuiteServiceError>> + Send;
    fn deny(
        &self,
        input: AuthorizationDeny,
    ) -> impl Future<Output = Result<AuthorizationResponse, SuiteServiceError>> + Send;
    fn exchange(
        &self,
        input: ExchangeRequest,
        now: Timestamp,
    ) -> impl Future<Output = Result<ExchangeResponse, SuiteServiceError>> + Send;
    fn list(
        &self,
        user: Uuid,
    ) -> impl Future<Output = Result<Vec<SuiteLinkView>, SuiteServiceError>> + Send;
    fn get(
        &self,
        user: Uuid,
        id: Uuid,
    ) -> impl Future<Output = Result<SuiteLinkView, SuiteServiceError>> + Send;
    fn update(
        &self,
        user: Uuid,
        id: Uuid,
        xp: Option<bool>,
        mode: Option<RewardMode>,
        now: Timestamp,
    ) -> impl Future<Output = Result<SuiteLinkView, SuiteServiceError>> + Send;
    fn disconnect(
        &self,
        user: Uuid,
        id: Uuid,
        now: Timestamp,
    ) -> impl Future<Output = Result<(), SuiteServiceError>> + Send;
    fn test(
        &self,
        user: Uuid,
        id: Uuid,
        now: Timestamp,
    ) -> impl Future<Output = Result<(), SuiteServiceError>> + Send;
    fn reenable(
        &self,
        user: Uuid,
        id: Uuid,
        now: Timestamp,
    ) -> impl Future<Output = Result<SuiteLinkView, SuiteServiceError>> + Send;
    fn replay(
        &self,
        user: Uuid,
        id: Uuid,
        since: Date,
        now: Timestamp,
    ) -> impl Future<Output = Result<u64, SuiteServiceError>> + Send;
    fn deliveries(
        &self,
        user: Uuid,
        id: Uuid,
    ) -> impl Future<Output = Result<Vec<SuiteDeliveryRecord>, SuiteServiceError>> + Send;
    fn revoke_from_peer(
        &self,
        id: Uuid,
        headers: SignedHeaders,
        body: Vec<u8>,
        now: Timestamp,
    ) -> impl Future<Output = Result<(), SuiteServiceError>> + Send;
    fn ingest(
        &self,
        id: Uuid,
        headers: SignedHeaders,
        body: Vec<u8>,
        now: Timestamp,
    ) -> impl Future<Output = Result<IngestResult, SuiteServiceError>> + Send;
    /// The id of the active registered peer named `source`, for metric labels.
    fn registered_peer(&self, source: &str) -> Option<&str>;
}

pub struct SuiteModule<P: SuitePorts, A = NoSuiteApplier> {
    pub links: SuiteLinkService<P>,
    pub delivery: SuiteDeliveryService<P>,
    pub ingest: SuiteIngestService<P, A>,
}
impl<P: SuitePorts, A: SuiteEventApplier> SuiteApi for SuiteModule<P, A> {
    fn registered_peer(&self, source: &str) -> Option<&str> {
        let peer = self.ingest.context.registry.active_peer(source)?;
        Some(&peer.metadata.id)
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn peers(&self, user: Uuid) -> Result<Vec<SuitePeerView>, SuiteServiceError> {
        self.links.peers(user).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn start(
        &self,
        u: SuiteUser,
        i: LinkStartRequest,
        n: Timestamp,
    ) -> Result<LinkStartResponse, SuiteServiceError> {
        self.links.start(u, i, n).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn callback(
        &self,
        i: LinkCallbackQuery,
        n: Timestamp,
    ) -> Result<CallbackRedirect, SuiteServiceError> {
        self.links.callback(i, n).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn complete(
        &self,
        u: SuiteUser,
        id: Uuid,
        c: String,
        n: Timestamp,
    ) -> Result<SuiteLinkView, SuiteServiceError> {
        self.links
            .complete(u, id, c, n)
            .await
            .map(|link| SuiteLinkView::new(link, n))
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn preview(
        &self,
        u: SuiteUser,
        c: String,
        h: Option<String>,
        d: Option<String>,
    ) -> Result<AuthorizationPreview, SuiteServiceError> {
        self.links.preview(u, c, h, d).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn authorize(
        &self,
        u: SuiteUser,
        i: AuthorizationRequest,
        n: Timestamp,
    ) -> Result<AuthorizationResponse, SuiteServiceError> {
        self.links.authorize(u, i, n).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn deny(&self, i: AuthorizationDeny) -> Result<AuthorizationResponse, SuiteServiceError> {
        self.links.deny(&i)
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn exchange(
        &self,
        i: ExchangeRequest,
        n: Timestamp,
    ) -> Result<ExchangeResponse, SuiteServiceError> {
        self.links.exchange(i, n).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn list(&self, u: Uuid) -> Result<Vec<SuiteLinkView>, SuiteServiceError> {
        let now = self.links.context.clock.now();
        self.links.list(u).await.map(|links| {
            links
                .into_iter()
                .map(|link| SuiteLinkView::new(link, now))
                .collect()
        })
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn get(&self, u: Uuid, id: Uuid) -> Result<SuiteLinkView, SuiteServiceError> {
        self.links
            .get(u, id)
            .await
            .map(|link| SuiteLinkView::new(link, self.links.context.clock.now()))
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn update(
        &self,
        u: Uuid,
        id: Uuid,
        xp: Option<bool>,
        m: Option<RewardMode>,
        n: Timestamp,
    ) -> Result<SuiteLinkView, SuiteServiceError> {
        self.links
            .update(u, id, xp, m, n)
            .await
            .map(|link| SuiteLinkView::new(link, n))
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn disconnect(&self, u: Uuid, id: Uuid, n: Timestamp) -> Result<(), SuiteServiceError> {
        self.links.disconnect(u, id, n).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn test(&self, u: Uuid, id: Uuid, n: Timestamp) -> Result<(), SuiteServiceError> {
        self.delivery.test(u, id, n).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn reenable(
        &self,
        u: Uuid,
        id: Uuid,
        n: Timestamp,
    ) -> Result<SuiteLinkView, SuiteServiceError> {
        self.links
            .reenable(u, id, n)
            .await
            .map(|link| SuiteLinkView::new(link, n))
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn replay(
        &self,
        u: Uuid,
        id: Uuid,
        s: Date,
        n: Timestamp,
    ) -> Result<u64, SuiteServiceError> {
        self.delivery.replay(u, id, s, n).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn deliveries(
        &self,
        u: Uuid,
        id: Uuid,
    ) -> Result<Vec<SuiteDeliveryRecord>, SuiteServiceError> {
        Ok(self
            .links
            .context
            .store
            .deliveries(u, id, SUITE_DELIVERIES_PAGE_SIZE)
            .await?)
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn revoke_from_peer(
        &self,
        id: Uuid,
        h: SignedHeaders,
        b: Vec<u8>,
        n: Timestamp,
    ) -> Result<(), SuiteServiceError> {
        self.ingest.revoke_from_peer(id, h, b, n).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn ingest(
        &self,
        id: Uuid,
        h: SignedHeaders,
        b: Vec<u8>,
        n: Timestamp,
    ) -> Result<IngestResult, SuiteServiceError> {
        self.ingest.ingest(id, h, b, n).await
    }
}

pub trait SuiteDeliveryRunner: Send + Sync + 'static {
    fn deliver(
        &self,
        job: SuiteDeliverJobV1,
        now: Timestamp,
        lease: &DeliveryLease,
    ) -> impl Future<Output = Result<DeliveryAction, SuiteServiceError>> + Send;
    fn revoke(
        &self,
        job: SuiteRevokeJobV1,
        now: Timestamp,
    ) -> impl Future<Output = Result<DeliveryAction, SuiteServiceError>> + Send;
    /// Records a job whose action was [`DeliveryAction::Withheld`] and counts it. The job handler
    /// calls it; a runner that wraps another one passes the call on.
    fn withhold(
        &self,
        lease: &DeliveryLease,
        now: Timestamp,
    ) -> impl Future<Output = Result<(), SuiteServiceError>> + Send;
    fn cleanup(
        &self,
        now: Timestamp,
    ) -> impl Future<Output = Result<SuiteCleanupOutcome, SuiteServiceError>> + Send;
}
impl<P: SuitePorts> SuiteDeliveryRunner for SuiteDeliveryService<P> {
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn deliver(
        &self,
        j: SuiteDeliverJobV1,
        n: Timestamp,
        lease: &DeliveryLease,
    ) -> Result<DeliveryAction, SuiteServiceError> {
        self.deliver_claimed(j, n, Some(lease)).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn revoke(
        &self,
        j: SuiteRevokeJobV1,
        n: Timestamp,
    ) -> Result<DeliveryAction, SuiteServiceError> {
        self.revoke(j, n).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn withhold(&self, lease: &DeliveryLease, n: Timestamp) -> Result<(), SuiteServiceError> {
        self.withhold(lease, n).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn cleanup(&self, n: Timestamp) -> Result<SuiteCleanupOutcome, SuiteServiceError> {
        self.cleanup(n).await
    }
}

fn ingest_metric(outcome: &'static str) {
    let outcome = MetricLabel::fixed(outcome);
    metrics::counter!(SUITE_EVENTS_INGESTED_TOTAL, "outcome" => outcome.as_label()).increment(1);
}
fn delivery_metric(action: DeliveryAction) {
    if let Some(outcome) = action.outcome().map(MetricLabel::fixed) {
        metrics::counter!(SUITE_DELIVERIES_TOTAL, "outcome" => outcome.as_label()).increment(1);
    }
}

#[cfg(test)]
mod metric_tests {
    use metrics_util::debugging::{DebugValue, DebuggingRecorder};

    use super::*;

    #[test]
    fn delivery_and_ingest_counters_use_fixed_names() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || {
            delivery_metric(DeliveryAction::Delivered);
            delivery_metric(DeliveryAction::LinkMissing);
            delivery_metric(DeliveryAction::LinkRevoked);
            delivery_metric(DeliveryAction::Withheld);
            ingest_metric("granted");
        });
        let mut samples = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .map(|(key, _, _, value)| {
                let labels = key
                    .key()
                    .labels()
                    .map(|label| format!("{}={}", label.key(), label.value()))
                    .collect::<Vec<_>>();
                (key.key().name().to_owned(), labels, value)
            })
            .collect::<Vec<_>>();
        samples.sort_by(|left, right| (&left.0, &left.1).cmp(&(&right.0, &right.1)));
        assert_eq!(
            samples,
            vec![
                (
                    "suite_deliveries_total".to_owned(),
                    vec!["outcome=delivered".to_owned()],
                    DebugValue::Counter(1)
                ),
                (
                    "suite_deliveries_total".to_owned(),
                    vec!["outcome=withheld".to_owned()],
                    DebugValue::Counter(1)
                ),
                (
                    "suite_events_ingested_total".to_owned(),
                    vec!["outcome=granted".to_owned()],
                    DebugValue::Counter(1)
                ),
            ]
        );
    }
}
