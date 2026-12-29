//! One-call wiring of the PostgreSQL suite adapters for a product backend.
//!
//! ```no_run
//! # use std::sync::Arc;
//! # use axum::Router;
//! # use baukit_credential_vault::managed::{ManagedKeys, PostgresKeyRingStore};
//! # use baukit_erasure::ProductErasure;
//! # use baukit_jobs::JobStore;
//! # use baukit_ratelimit::SharedRateLimitStore;
//! # use baukit_suite::adapters::postgres::{PostgresSuiteEventOutbox, SuiteErasureOwnerLookup};
//! # use baukit_suite::compose::{PostgresSuite, SuiteSettings};
//! # use baukit_suite::config::SuiteConfig;
//! # use baukit_suite::domain::SuiteEvent;
//! # use baukit_suite::ports::{
//! #     AppliedOutcome, SuiteApplyEvent, SuiteEventApplier, SuiteIdentity, SuiteIdentitySource, SuiteReplaySource,
//! #     SuiteStoreError,
//! # };
//! # use jiff::civil::Date;
//! # use sqlx::{PgConnection, PgPool};
//! # use uuid::Uuid;
//! # struct Config { suite: SuiteConfig }
//! # struct ProductSuiteIdentitySource;
//! # impl ProductSuiteIdentitySource { fn new(_: PgPool) -> Self { Self } }
//! # impl SuiteIdentitySource for ProductSuiteIdentitySource {
//! #     async fn identity(&self, _: Uuid) -> Result<SuiteIdentity, SuiteStoreError> { todo!() }
//! #     async fn identity_in_transaction(&self, _: &mut PgConnection, _: Uuid) -> Result<SuiteIdentity, SuiteStoreError> { todo!() }
//! # }
//! # struct ProductSuiteReplaySource;
//! # impl SuiteReplaySource for ProductSuiteReplaySource {
//! #     async fn replay_since(&self, _: &mut PgConnection, _: Uuid, _: Date) -> Result<Vec<SuiteEvent>, SuiteStoreError> { todo!() }
//! # }
//! # struct ProductSuiteEventApplier;
//! # impl SuiteEventApplier for ProductSuiteEventApplier {
//! #     async fn apply(&self, _: &mut PgConnection, _: SuiteApplyEvent<'_>) -> Result<AppliedOutcome, SuiteStoreError> { todo!() }
//! # }
//! # struct ProductSuiteErasureOwnerLookup;
//! # impl ProductSuiteErasureOwnerLookup { fn new(_: PgPool) -> Self { Self } }
//! # impl SuiteErasureOwnerLookup for ProductSuiteErasureOwnerLookup {
//! #     async fn owner(&self, _: &str) -> Result<Option<Uuid>, sqlx::Error> { todo!() }
//! #     async fn owner_in_transaction(&self, _: &mut PgConnection, _: &str) -> Result<Option<Uuid>, sqlx::Error> { todo!() }
//! #     async fn lock_owner_in_transaction(&self, _: &mut PgConnection, _: Uuid) -> Result<(), sqlx::Error> { todo!() }
//! # }
//! # struct PostgresProfileErasure;
//! # impl ProductErasure for PostgresProfileErasure {
//! #     async fn erase(&self, _: &mut baukit_erasure::PgUnitOfWork, _: &str) -> Result<(), sqlx::Error> { Ok(()) }
//! # }
//! # struct PostgresRepository;
//! # impl PostgresRepository { fn new(_: PgPool, _: Arc<PostgresSuiteEventOutbox<ProductSuiteIdentitySource>>) -> Self { Self } }
//! # fn wire<J: JobStore + 'static>(
//! #     APP_ID: &str, PEERS_JSON: &str, CATALOG_JSON: &str, config: Config,
//! #     keys: Option<ManagedKeys<PostgresKeyRingStore>>, pool: PgPool, limiter: SharedRateLimitStore, job_store: J,
//! # ) -> Result<(), Box<dyn std::error::Error>> {
//! let settings = SuiteSettings::new(APP_ID, PEERS_JSON, CATALOG_JSON, &config.suite, keys)?;
//! let suite = PostgresSuite::builder(pool.clone(), settings, limiter)
//!     .identity(Arc::new(ProductSuiteIdentitySource::new(pool.clone())))
//!     .replay(Arc::new(ProductSuiteReplaySource))
//!     .applier(Arc::new(ProductSuiteEventApplier))
//!     .erasure_lookup(
//!         Arc::new(ProductSuiteErasureOwnerLookup::new(pool.clone())),
//!         Arc::new(PostgresProfileErasure),
//!     )
//!     .build()?;
//! let repository = PostgresRepository::new(pool.clone(), suite.outbox.clone());
//! let routes = Router::new().nest("/api/v1", suite.router(suite.api()));
//! let worker = suite.worker(Arc::new(job_store))?;
//! # let _ = (repository, routes, worker);
//! # Ok(())
//! # }
//! ```

use baukit_core::{clock::SystemClock, rng::OsSecretRng};
use std::sync::Arc;

use baukit_config::ValidationErrors;
use baukit_credential_vault::managed::{ManagedKeys, PostgresKeyRingStore};
use baukit_ratelimit::{RateLimitStore, SharedRateLimitStore};
use sqlx::PgPool;

use std::marker::PhantomData;

use baukit_erasure::ProductErasure;

use crate::{
    adapters::{
        peer::ReqwestSuitePeerClient,
        postgres::{
            PostgresSuiteErasure, PostgresSuiteEventOutbox, PostgresSuiteLinkStore,
            SuiteErasureOwnerLookup,
        },
    },
    config::SuiteConfig,
    domain::{PayloadCatalog, SuiteDataError},
    ports::{
        SuiteErasureLinks, SuiteEventApplier, SuiteIdentitySource, SuitePeerClient,
        SuiteReplaySource, SuiteStoreError,
    },
    services::{
        NoSuiteApplier, SuiteContext, SuiteDeliveryService, SuiteDependencies,
        SuiteErasureNotificationService, SuiteIngestService, SuiteLinkService, SuiteLinkTrace,
        SuiteModule, SuitePorts, SuiteServiceConfig,
    },
};

/// Product catalog constants and the deployment's suite configuration.
pub struct SuiteSettings {
    pub app_id: String,
    pub peers_json: String,
    pub catalog: Arc<PayloadCatalog>,
    pub config: SuiteConfig,
    /// Keys of the suite ring. Required when peers are configured.
    pub keys: Option<ManagedKeys<PostgresKeyRingStore>>,
}

impl SuiteSettings {
    /// Parses the payload catalog.
    ///
    /// # Errors
    ///
    /// `Data` when `catalog_json` is not a valid payload catalog.
    pub fn new(
        app_id: &str,
        peers_json: &str,
        catalog_json: &str,
        config: &SuiteConfig,
        keys: Option<ManagedKeys<PostgresKeyRingStore>>,
    ) -> Result<Self, SuiteComposeError> {
        let catalog = Arc::new(PayloadCatalog::from_json(catalog_json)?);
        Ok(Self::with_catalog(
            app_id, peers_json, catalog, config, keys,
        ))
    }

    /// For products that build the catalog in code.
    pub fn with_catalog(
        app_id: &str,
        peers_json: &str,
        catalog: Arc<PayloadCatalog>,
        config: &SuiteConfig,
        keys: Option<ManagedKeys<PostgresKeyRingStore>>,
    ) -> Self {
        Self {
            app_id: app_id.to_owned(),
            peers_json: peers_json.to_owned(),
            catalog,
            config: config.clone(),
            keys,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SuiteComposeError {
    #[error("suite configuration is invalid: {0}")]
    Config(#[from] ValidationErrors),
    #[error("suite catalog or peer registry is invalid: {0}")]
    Data(#[from] SuiteDataError),
    #[error("suite peer client could not be created: {0}")]
    Peer(String),
    #[error("suite public rate limit is invalid: {0}")]
    Quota(#[from] baukit_ratelimit::QuotaError),
    #[error("suite builder is missing {0}")]
    Missing(&'static str),
}

/// The port types of a PostgreSQL suite with product identity `I` and replay source `R`.
pub struct PostgresSuitePorts<I, R, Q = ReqwestSuitePeerClient, L = SharedRateLimitStore>(
    PortsMarker<I, R, Q, L>,
);
type PortsMarker<I, R, Q, L> = PhantomData<fn() -> (I, R, Q, L)>;

impl<I, R, Q, L> SuitePorts for PostgresSuitePorts<I, R, Q, L>
where
    I: SuiteIdentitySource,
    R: SuiteReplaySource,
    Q: SuitePeerClient,
    L: RateLimitStore + Clone,
{
    type Store = PostgresSuiteLinkStore;
    type Outbox = PostgresSuiteEventOutbox<I>;
    type Peer = Q;
    type Limiter = L;
    type Replay = R;
    type Identities = I;
    type Clock = SystemClock;
    type SecretRng = OsSecretRng;
}

/// Context, delivery service and protocol module of [`PostgresSuite`].
pub type PostgresSuiteContext<I, R, Q = ReqwestSuitePeerClient, L = SharedRateLimitStore> =
    SuiteContext<PostgresSuitePorts<I, R, Q, L>>;
pub type PostgresSuiteDelivery<I, R, Q = ReqwestSuitePeerClient, L = SharedRateLimitStore> =
    SuiteDeliveryService<PostgresSuitePorts<I, R, Q, L>>;
type SuiteBuild<I, R, A, O, E, Q, L> =
    Result<PostgresSuite<I, R, A, O, E, Q, L>, SuiteComposeError>;

/// The erasure notifier [`PostgresSuite::notifier`] returns.
pub type PostgresSuiteNotifier<I, R, O, E, Q = ReqwestSuitePeerClient, L = SharedRateLimitStore> =
    Arc<
        SuiteErasureNotificationService<
            PostgresSuiteErasure<O, E>,
            PostgresSuiteDelivery<I, R, Q, L>,
        >,
    >;
pub type PostgresSuiteModule<
    I,
    R,
    A = NoSuiteApplier,
    Q = ReqwestSuitePeerClient,
    L = SharedRateLimitStore,
> = SuiteModule<PostgresSuitePorts<I, R, Q, L>, A>;

/// The owner lookup and product erasure types of a suite built without erasure.
pub enum NoSuiteErasure {}

impl SuiteErasureOwnerLookup for NoSuiteErasure {
    async fn owner(&self, _: &str) -> Result<Option<uuid::Uuid>, sqlx::Error> {
        match *self {}
    }
    async fn owner_in_transaction(
        &self,
        _: &mut sqlx::PgConnection,
        _: &str,
    ) -> Result<Option<uuid::Uuid>, sqlx::Error> {
        match *self {}
    }
    async fn lock_owner_in_transaction(
        &self,
        _: &mut sqlx::PgConnection,
        _: uuid::Uuid,
    ) -> Result<(), sqlx::Error> {
        match *self {}
    }
}

impl ProductErasure for NoSuiteErasure {
    async fn erase(
        &self,
        _: &mut baukit_erasure::PgUnitOfWork,
        _: &str,
    ) -> Result<(), sqlx::Error> {
        match *self {}
    }
}

/// The identity and replay types of a builder that has not received them yet.
/// [`PostgresSuiteBuilder::build`] returns `Missing` while either is unset.
pub enum Unset {}

impl SuiteIdentitySource for Unset {
    async fn identity(
        &self,
        _: uuid::Uuid,
    ) -> Result<crate::ports::SuiteIdentity, SuiteStoreError> {
        match *self {}
    }
    async fn identity_in_transaction(
        &self,
        _: &mut sqlx::PgConnection,
        _: uuid::Uuid,
    ) -> Result<crate::ports::SuiteIdentity, SuiteStoreError> {
        match *self {}
    }
}

impl SuiteReplaySource for Unset {
    async fn replay_since(
        &self,
        _: &mut sqlx::PgConnection,
        _: uuid::Uuid,
        _: jiff::civil::Date,
    ) -> Result<Vec<crate::domain::SuiteEvent>, SuiteStoreError> {
        match *self {}
    }
}

/// Fully wired suite services backed by PostgreSQL.
///
/// `I` and `R` are the product identity and replay sources, `A` the inbound event applier, `O`
/// and `E` the erasure owner lookup and product erasure, `Q` the peer client and `L` the limiter.
/// Name the assembled type once with an alias in the product.
pub struct PostgresSuite<
    I,
    R,
    A = NoSuiteApplier,
    O = NoSuiteErasure,
    E = NoSuiteErasure,
    Q = ReqwestSuitePeerClient,
    L = SharedRateLimitStore,
> where
    I: SuiteIdentitySource,
    R: SuiteReplaySource,
    Q: SuitePeerClient,
    L: RateLimitStore + Clone,
{
    pub context: Arc<PostgresSuiteContext<I, R, Q, L>>,
    pub outbox: Arc<PostgresSuiteEventOutbox<I>>,
    pub store: Arc<PostgresSuiteLinkStore>,
    pub delivery: Arc<PostgresSuiteDelivery<I, R, Q, L>>,
    /// Present when the builder received [`PostgresSuiteBuilder::erasure_lookup`].
    pub erasure: Option<Arc<PostgresSuiteErasure<O, E>>>,
    applier: Option<Arc<A>>,
    limiter: L,
    #[cfg(feature = "http")]
    public_limit: crate::adapters::public_limit::SuitePublicRateLimit,
}

#[must_use = "call build() to wire the suite"]
pub struct PostgresSuiteBuilder<
    I = Unset,
    R = Unset,
    A = NoSuiteApplier,
    O = NoSuiteErasure,
    E = NoSuiteErasure,
    Q = DefaultSuitePeer,
    L = SharedRateLimitStore,
> {
    pool: PgPool,
    settings: SuiteSettings,
    limiter: L,
    identity: Option<Arc<I>>,
    replay: Option<Arc<R>>,
    applier: Option<Arc<A>>,
    erasure: Option<(Arc<O>, Arc<E>)>,
    peer: Q,
    share_xp: Option<bool>,
    link_trace: SuiteLinkTrace,
    #[cfg(feature = "http")]
    public_limit: Option<crate::adapters::public_limit::SuitePublicRateLimit>,
}

impl PostgresSuite<Unset, Unset> {
    /// `limiter` backs the service quotas and the public route IP limit.
    pub fn builder<L: RateLimitStore + Clone>(
        pool: PgPool,
        settings: SuiteSettings,
        limiter: L,
    ) -> PostgresSuiteBuilder<
        Unset,
        Unset,
        NoSuiteApplier,
        NoSuiteErasure,
        NoSuiteErasure,
        DefaultSuitePeer,
        L,
    > {
        PostgresSuiteBuilder {
            pool,
            settings,
            limiter,
            identity: None,
            replay: None,
            applier: None,
            erasure: None,
            peer: DefaultSuitePeer,
            share_xp: None,
            link_trace: SuiteLinkTrace::disabled(),
            #[cfg(feature = "http")]
            public_limit: None,
        }
    }
}

impl<I, R, A, O, E, Q, L> PostgresSuite<I, R, A, O, E, Q, L>
where
    I: SuiteIdentitySource,
    R: SuiteReplaySource,
    A: SuiteEventApplier,
    O: SuiteErasureOwnerLookup,
    E: ProductErasure,
    Q: SuitePeerClient,
    L: RateLimitStore + Clone,
{
    /// Protocol module with the builder's applier. Without one, inbound events are rejected.
    pub fn module(&self) -> PostgresSuiteModule<I, R, A, Q, L> {
        self.module_with_ingest(SuiteIngestService::with_optional_applier(
            Arc::clone(&self.context),
            self.applier.clone(),
        ))
    }

    /// Protocol module for an applier that needs the outbox, such as a repository-backed one.
    pub fn module_with<B: SuiteEventApplier>(
        &self,
        applier: Arc<B>,
    ) -> PostgresSuiteModule<I, R, B, Q, L> {
        self.module_with_ingest(SuiteIngestService::new(Arc::clone(&self.context), applier))
    }

    pub fn api(&self) -> Arc<PostgresSuiteModule<I, R, A, Q, L>> {
        Arc::new(self.module())
    }

    /// Erasure notifier that revokes the links of an erased subject at each peer.
    pub fn notifier(&self) -> Option<PostgresSuiteNotifier<I, R, O, E, Q, L>> {
        self.erasure
            .clone()
            .map(|erasure| self.erasure_notifier(erasure))
    }

    /// Notifier over product-supplied erasure links.
    pub fn erasure_notifier<K: SuiteErasureLinks>(
        &self,
        links: Arc<K>,
    ) -> Arc<SuiteErasureNotificationService<K, PostgresSuiteDelivery<I, R, Q, L>>> {
        Arc::new(SuiteErasureNotificationService::new(
            links,
            Arc::clone(&self.delivery),
        ))
    }

    pub const fn limiter(&self) -> &L {
        &self.limiter
    }

    fn module_with_ingest<B: SuiteEventApplier>(
        &self,
        ingest: SuiteIngestService<PostgresSuitePorts<I, R, Q, L>, B>,
    ) -> PostgresSuiteModule<I, R, B, Q, L> {
        SuiteModule {
            links: SuiteLinkService::new(Arc::clone(&self.context)),
            delivery: SuiteDeliveryService::new(Arc::clone(&self.context)),
            ingest,
        }
    }
}

impl<I, R, A, O, E, Q, L> PostgresSuiteBuilder<I, R, A, O, E, Q, L> {
    pub fn identity<J: SuiteIdentitySource>(
        self,
        identity: Arc<J>,
    ) -> PostgresSuiteBuilder<J, R, A, O, E, Q, L> {
        PostgresSuiteBuilder {
            identity: Some(identity),
            pool: self.pool,
            settings: self.settings,
            limiter: self.limiter,
            replay: self.replay,
            applier: self.applier,
            erasure: self.erasure,
            peer: self.peer,
            share_xp: self.share_xp,
            link_trace: self.link_trace,
            #[cfg(feature = "http")]
            public_limit: self.public_limit,
        }
    }

    pub fn replay<S: SuiteReplaySource>(
        self,
        replay: Arc<S>,
    ) -> PostgresSuiteBuilder<I, S, A, O, E, Q, L> {
        PostgresSuiteBuilder {
            replay: Some(replay),
            pool: self.pool,
            settings: self.settings,
            limiter: self.limiter,
            identity: self.identity,
            applier: self.applier,
            erasure: self.erasure,
            peer: self.peer,
            share_xp: self.share_xp,
            link_trace: self.link_trace,
            #[cfg(feature = "http")]
            public_limit: self.public_limit,
        }
    }

    /// Inbound event applier. Use [`PostgresSuite::module_with`] when it needs the outbox.
    pub fn applier<B: SuiteEventApplier>(
        self,
        applier: Arc<B>,
    ) -> PostgresSuiteBuilder<I, R, B, O, E, Q, L> {
        PostgresSuiteBuilder {
            applier: Some(applier),
            pool: self.pool,
            settings: self.settings,
            limiter: self.limiter,
            identity: self.identity,
            replay: self.replay,
            erasure: self.erasure,
            peer: self.peer,
            share_xp: self.share_xp,
            link_trace: self.link_trace,
            #[cfg(feature = "http")]
            public_limit: self.public_limit,
        }
    }

    /// Wraps the product erasure so suite rows are deleted in the same transaction.
    pub fn erasure_lookup<P: SuiteErasureOwnerLookup, F: ProductErasure>(
        self,
        owners: Arc<P>,
        product: Arc<F>,
    ) -> PostgresSuiteBuilder<I, R, A, P, F, Q, L> {
        PostgresSuiteBuilder {
            erasure: Some((owners, product)),
            pool: self.pool,
            settings: self.settings,
            limiter: self.limiter,
            identity: self.identity,
            replay: self.replay,
            applier: self.applier,
            peer: self.peer,
            share_xp: self.share_xp,
            link_trace: self.link_trace,
            #[cfg(feature = "http")]
            public_limit: self.public_limit,
        }
    }

    /// Replaces the guarded reqwest client, for example with a test double.
    pub fn peer<P: SuitePeerClient>(
        self,
        peer: Arc<P>,
    ) -> PostgresSuiteBuilder<I, R, A, O, E, Arc<P>, L> {
        PostgresSuiteBuilder {
            peer,
            pool: self.pool,
            settings: self.settings,
            limiter: self.limiter,
            identity: self.identity,
            replay: self.replay,
            applier: self.applier,
            erasure: self.erasure,
            share_xp: self.share_xp,
            link_trace: self.link_trace,
            #[cfg(feature = "http")]
            public_limit: self.public_limit,
        }
    }

    /// Overrides `SuiteConfig::share_xp` for products that never emit XP.
    pub fn share_xp(mut self, share_xp: bool) -> Self {
        self.share_xp = Some(share_xp);
        self
    }

    /// Writes SuiteLink trace events in a trace build.
    pub fn link_trace(mut self, link_trace: SuiteLinkTrace) -> Self {
        self.link_trace = link_trace;
        self
    }

    #[cfg(feature = "http")]
    pub fn public_rate_limit(
        mut self,
        limit: crate::adapters::public_limit::SuitePublicRateLimit,
    ) -> Self {
        self.public_limit = Some(limit);
        self
    }
}

/// The peer client a builder uses: [`DefaultSuitePeer`] or the `Arc` passed to
/// [`PostgresSuiteBuilder::peer`].
pub trait SuitePeerSlot {
    type Peer: SuitePeerClient;
    /// # Errors
    ///
    /// `Peer` when the default client cannot be built.
    fn into_peer(self, config: &SuiteConfig) -> Result<Arc<Self::Peer>, SuiteComposeError>;
}

/// The guarded reqwest client, built with [`ReqwestSuitePeerClient::from_config`].
pub struct DefaultSuitePeer;

impl SuitePeerSlot for DefaultSuitePeer {
    type Peer = ReqwestSuitePeerClient;
    fn into_peer(self, config: &SuiteConfig) -> Result<Arc<Self::Peer>, SuiteComposeError> {
        ReqwestSuitePeerClient::from_config(config)
            .map(Arc::new)
            .map_err(|error| SuiteComposeError::Peer(error.to_string()))
    }
}

impl<P: SuitePeerClient> SuitePeerSlot for Arc<P> {
    type Peer = P;
    fn into_peer(self, _: &SuiteConfig) -> Result<Arc<P>, SuiteComposeError> {
        Ok(self)
    }
}

impl<I, R, A, O, E, Q, L> PostgresSuiteBuilder<I, R, A, O, E, Q, L>
where
    I: SuiteIdentitySource,
    R: SuiteReplaySource,
    A: SuiteEventApplier,
    O: SuiteErasureOwnerLookup,
    E: ProductErasure,
    Q: SuitePeerSlot,
    L: RateLimitStore + Clone,
{
    /// Validates the configuration and requires data keys whenever peers are configured.
    ///
    /// # Errors
    ///
    /// `Missing` without an identity or replay source, `Config` when the suite config, peer registry
    /// or key requirement fails validation, `Data` for an invalid registry, `Peer` when the default
    /// peer client cannot be built, and `Quota` when the default public limit is invalid.
    pub fn build(self) -> SuiteBuild<I, R, A, O, E, Q::Peer, L> {
        let Self {
            pool,
            settings,
            limiter,
            identity,
            replay,
            applier,
            erasure,
            peer,
            share_xp,
            link_trace,
            #[cfg(feature = "http")]
            public_limit,
        } = self;
        let identity = identity.ok_or(SuiteComposeError::Missing("identity"))?;
        let replay = replay.ok_or(SuiteComposeError::Missing("replay"))?;
        let config = &settings.config;
        config.validate_for(
            &settings.app_id,
            &settings.peers_json,
            settings.keys.as_ref(),
        )?;
        let registry = Arc::new(config.registry(&settings.app_id, &settings.peers_json)?);
        let share_xp = share_xp.unwrap_or(config.share_xp);
        let peer = peer.into_peer(config)?;
        let outbox = Arc::new(PostgresSuiteEventOutbox::new(
            pool.clone(),
            Arc::clone(&registry),
            Arc::clone(&settings.catalog),
            Arc::clone(&identity),
            share_xp,
        ));
        let store = Arc::new(PostgresSuiteLinkStore::new(pool));
        let context = SuiteContext::new(
            registry,
            settings.catalog,
            SuiteDependencies {
                store: Arc::clone(&store),
                outbox: Arc::clone(&outbox),
                peer,
                limiter: limiter.clone(),
                replay,
                identities: identity,
                clock: SystemClock,
                secret_rng: OsSecretRng,
            },
            SuiteServiceConfig {
                keys: settings.keys,
                initial_replay_days: config.initial_replay_days,
                share_xp,
            },
        )
        .with_link_trace(link_trace);
        let context = Arc::new(context);
        let erasure = erasure.map(|(owners, product)| {
            Arc::new(PostgresSuiteErasure::new((*store).clone(), owners, product))
        });
        Ok(PostgresSuite {
            delivery: Arc::new(SuiteDeliveryService::new(Arc::clone(&context))),
            context,
            outbox,
            store,
            erasure,
            applier,
            limiter,
            #[cfg(feature = "http")]
            public_limit: match public_limit {
                Some(limit) => limit,
                None => crate::adapters::public_limit::SuitePublicRateLimit::new()?,
            },
        })
    }
}

#[cfg(feature = "http")]
impl<I, R, A, O, E, Q, L> PostgresSuite<I, R, A, O, E, Q, L>
where
    I: SuiteIdentitySource,
    R: SuiteReplaySource,
    Q: SuitePeerClient,
    L: RateLimitStore + Clone,
{
    /// All suite routes; callback, exchange and peer revoke carry the per-IP limit.
    /// Nest it under the product API prefix behind the middleware that inserts `SuiteUser`. For a
    /// signed-in request that middleware also opens [`baukit_erasure::with_write_fence`], or the
    /// user routes that write answer 500.
    pub fn router<X: crate::services::SuiteApi>(&self, api: Arc<X>) -> axum::Router {
        crate::services::link_trace::propagate(crate::adapters::public_limit::limited_router(
            crate::adapters::http::SuiteHttpState { api },
            self.limiter.clone(),
            self.public_limit.clone(),
        ))
    }
}

/// The suite delivery worker over delivery runner `D` on job store `J`.
#[cfg(feature = "jobs")]
pub type SuiteWorker<D, J = baukit_jobs::PostgresJobStore> =
    baukit_jobs::WorkerRunner<crate::adapters::jobs::SuiteJobHandler<D>, J>;
#[cfg(feature = "jobs")]
type SuiteWorkerResult<D, J> = Result<SuiteWorker<D, J>, baukit_jobs::RunnerError>;

#[cfg(feature = "jobs")]
impl<I, R, A, O, E, Q, L> PostgresSuite<I, R, A, O, E, Q, L>
where
    I: SuiteIdentitySource,
    R: SuiteReplaySource,
    Q: SuitePeerClient,
    L: RateLimitStore + Clone,
{
    /// Delivery worker on `SUITE_QUEUE` with four slots, 30 s to 6 h retry
    /// backoff and one running delivery per peer app.
    ///
    /// # Errors
    ///
    /// Same as [`Self::worker_with`] with the default worker config.
    pub fn worker<J: baukit_jobs::JobStore>(
        &self,
        store: Arc<J>,
    ) -> SuiteWorkerResult<PostgresSuiteDelivery<I, R, Q, L>, J> {
        self.worker_with(store, Arc::clone(&self.delivery), default_worker_config())
    }

    /// Worker for a product delivery runner that wraps [`PostgresSuite::delivery`].
    ///
    /// Start from [`default_worker_config`] so `max_per_key` stays at
    /// [`SUITE_DELIVERY_MAX_PER_KEY`](crate::domain::SUITE_DELIVERY_MAX_PER_KEY):
    /// deliveries carry the peer app as their concurrency key, and without the
    /// limit one hanging peer can hold every worker slot.
    ///
    /// # Errors
    ///
    /// `RunnerError::InvalidConfig` when `config` is invalid for the suite job types.
    pub fn worker_with<J: baukit_jobs::JobStore, D: crate::services::SuiteDeliveryRunner>(
        &self,
        store: Arc<J>,
        delivery: Arc<D>,
        config: baukit_jobs::WorkerConfig,
    ) -> Result<SuiteWorker<D, J>, baukit_jobs::RunnerError> {
        baukit_jobs::WorkerRunner::new(
            store,
            Arc::new(crate::adapters::jobs::SuiteJobHandler::new(delivery)),
            config,
        )
    }
}

#[cfg(feature = "jobs")]
const WORKER_CONCURRENCY: usize = 4;
#[cfg(feature = "jobs")]
const RETRY_INITIAL: std::time::Duration = std::time::Duration::from_secs(30);
#[cfg(feature = "jobs")]
const RETRY_MAX: std::time::Duration = std::time::Duration::from_secs(6 * 60 * 60);

#[cfg(feature = "jobs")]
pub fn default_worker_config() -> baukit_jobs::WorkerConfig {
    baukit_jobs::WorkerConfig {
        queue: crate::domain::SUITE_QUEUE,
        concurrency: WORKER_CONCURRENCY,
        retry_initial: RETRY_INITIAL,
        retry_max: RETRY_MAX,
        max_per_key: std::num::NonZeroU32::new(crate::domain::SUITE_DELIVERY_MAX_PER_KEY),
        ..baukit_jobs::WorkerConfig::default()
    }
}

#[cfg(all(test, feature = "jobs"))]
mod worker_config_tests {
    use super::default_worker_config;
    use crate::domain::SUITE_DELIVERY_MAX_PER_KEY;

    #[test]
    fn default_worker_runs_one_delivery_per_peer() {
        let config = default_worker_config();

        assert_eq!(
            config.max_per_key.map(std::num::NonZeroU32::get),
            Some(SUITE_DELIVERY_MAX_PER_KEY)
        );
    }
}
