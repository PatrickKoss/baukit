//! Every suite secret survives a rotation of the data keys, in memory and on PostgreSQL.

use std::{
    collections::BTreeMap,
    error::Error,
    future::poll_fn,
    pin::pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::Poll,
};

use baukit_credential_vault::managed::{
    KeyRingStore, KeyRotation, KeyState, ManagedKeyError, ManagedKeys, MemoryKeyRingStep,
    MemoryKeyRingStore, PassTime, PostgresKeyRingStore, ResealBatch, RingKeys, RotationSchedule,
    SealedRows,
};
use baukit_erasure::with_system_writes;
use jiff::{SignedDuration, Timestamp, civil::Date};
use sqlx::{PgConnection, PgPool};
use tokio::sync::Mutex;
use uuid::Uuid;

#[path = "../tests/support/ring.rs"]
mod ring;
use ring::NoLog;

use crate::{
    SUITE_DELIVERY_PROBES_MIGRATION_SQL, SUITE_LOCK_ORDER_MIGRATION_SQL, SUITE_MIGRATION_SQL,
    SUITE_RECORD_IDS_MIGRATION_SQL, SUITE_RUNTIME_MIGRATION_SQL,
    SUITE_VALIDATE_LINK_CHECKS_MIGRATION_SQL,
    adapters::postgres::{PostgresSuiteLinkStore, SuiteSecretRows},
    compose::{PostgresSuite, SuiteSettings},
    config::SuiteConfig,
    domain::{
        DeliveryHealth, EncryptedPayload, ExchangeRequest, LinkRequest, LinkRole, LinkStartRequest,
        LinkStatus, PeerUrls, PreparedExchange, RewardMode, SuiteEvent, SuiteLink, pkce_challenge,
    },
    ports::{
        SuiteIdentity, SuiteIdentitySource, SuiteLinkStore as _, SuiteReplaySource, SuiteStoreError,
    },
    secrets::{LINK_SECRET, PKCE_VERIFIER, SuiteSecrets, seal, seal_again},
    services::{AuthorizationRequest, SuiteApi as _, SuiteServiceError, SuiteUser},
};

type TestError = Box<dyn Error + Send + Sync>;
type TestResult<T = ()> = Result<T, TestError>;

const PEERS: &str = include_str!("../../../../fixtures/suite-events/v1/peers.json");
const CATALOG: &str = include_str!("../../../../fixtures/suite-events/v1/catalog.json");
const FIVE_MINUTES: i64 = 5 * 60;
const DAY: i64 = 24 * 60 * 60;
const WRITERS: usize = 4;
const MAX_PASSES: usize = 50;
const ROWS_PAST_ONE_BATCH: usize = 120;
/// 32 zero bytes in base64url.
const TOKEN: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

type Sealed = Vec<(&'static str, EncryptedPayload)>;

/// One database with links and link requests. A request holds a verifier and a link secret.
trait Database: Clone + Send + Sync + 'static {
    type Keys: KeyRingStore + 'static;
    type Rows: SealedRows<<Self::Keys as KeyRingStore>::Step> + Clone + 'static;

    fn key_store(&self) -> Self::Keys;
    fn rows(&self) -> Self::Rows;
    fn insert_link(
        &self,
        secrets: &SuiteSecrets<Self::Keys>,
    ) -> impl Future<Output = Result<Uuid, SuiteServiceError>> + Send;
    fn insert_request(
        &self,
        secrets: &SuiteSecrets<Self::Keys>,
    ) -> impl Future<Output = Result<Uuid, SuiteServiceError>> + Send;
    fn sealed(&self, id: Uuid) -> impl Future<Output = TestResult<Sealed>> + Send;
}

#[derive(Clone, Default)]
struct InMemory {
    keys: MemoryKeyRingStore,
    rows: Arc<Mutex<BTreeMap<Uuid, Sealed>>>,
}

impl InMemory {
    /// Stores the payloads of one row as the foreign key allows it.
    async fn store(
        &self,
        id: Uuid,
        keys: &RingKeys,
        sealed: Sealed,
    ) -> Result<(), SuiteServiceError> {
        let mut rows = self.rows.lock().await;
        let known = self.keys.keys(keys.ring());
        let refused = |payload: &EncryptedPayload| {
            !known.iter().any(|key| key.version == payload.key_version)
        };
        if sealed.iter().any(|(_, payload)| refused(payload)) {
            return Err(SuiteStoreError::DataKeyGone.into());
        }
        rows.entry(id).or_default().extend(sealed);
        Ok(())
    }
}

impl Database for InMemory {
    type Keys = MemoryKeyRingStore;
    type Rows = Self;

    fn key_store(&self) -> MemoryKeyRingStore {
        self.keys.clone()
    }

    fn rows(&self) -> Self {
        self.clone()
    }

    async fn insert_link(
        &self,
        secrets: &SuiteSecrets<MemoryKeyRingStore>,
    ) -> Result<Uuid, SuiteServiceError> {
        let id = Uuid::now_v7();
        secrets
            .store(async |keys| {
                let sealed = vec![(LINK_SECRET, seal(&keys, id, LINK_SECRET, id.as_bytes())?)];
                self.store(id, &keys, sealed).await
            })
            .await?;
        Ok(id)
    }

    async fn insert_request(
        &self,
        secrets: &SuiteSecrets<MemoryKeyRingStore>,
    ) -> Result<Uuid, SuiteServiceError> {
        let id = Uuid::now_v7();
        for field in [PKCE_VERIFIER, LINK_SECRET] {
            secrets
                .store(async |keys| {
                    let sealed = vec![(field, seal(&keys, id, field, id.as_bytes())?)];
                    self.store(id, &keys, sealed).await
                })
                .await?;
        }
        Ok(id)
    }

    async fn sealed(&self, id: Uuid) -> TestResult<Sealed> {
        let rows = self.rows.lock().await;
        Ok(rows.get(&id).ok_or("row missing")?.clone())
    }
}

impl SealedRows<MemoryKeyRingStep> for InMemory {
    type Cursor = ();

    async fn count_by_version(
        &self,
        _: &mut MemoryKeyRingStep,
    ) -> Result<BTreeMap<i32, u64>, ManagedKeyError> {
        let mut counts = BTreeMap::new();
        for (_, payload) in self.rows.lock().await.values().flatten() {
            *counts.entry(payload.key_version).or_default() += 1;
        }
        Ok(counts)
    }

    async fn reseal(
        &self,
        _: &mut MemoryKeyRingStep,
        keys: &RingKeys,
        _: Option<&()>,
        _: u32,
    ) -> Result<ResealBatch<()>, ManagedKeyError> {
        let mut batch = ResealBatch {
            resealed: 0,
            unopenable: 0,
            next: None,
        };
        for (id, sealed) in self.rows.lock().await.iter_mut() {
            for (field, payload) in sealed {
                if payload.key_version >= keys.active_version() {
                    continue;
                }
                match seal_again(keys, *id, field, payload)? {
                    Some(again) => {
                        *payload = again;
                        batch.resealed += 1;
                    }
                    None => batch.unopenable += 1,
                }
            }
        }
        Ok(batch)
    }
}

#[derive(Clone)]
struct Postgres {
    pool: PgPool,
    _container: Arc<baukit_test::PostgresTestContainer>,
}

impl Postgres {
    async fn start() -> TestResult<Self> {
        let container = baukit_test::start_postgres().await?;
        let pool = PgPool::connect(container.connection_url()).await?;
        for migration in [
            baukit_jobs::POSTGRES_MIGRATION_SQL,
            baukit_jobs::POSTGRES_MIGRATION_0002_SQL,
            baukit_jobs::POSTGRES_MIGRATION_0003_SQL,
            baukit_jobs::POSTGRES_MIGRATION_0004_SQL,
            SUITE_MIGRATION_SQL,
            SUITE_RUNTIME_MIGRATION_SQL,
            SUITE_LOCK_ORDER_MIGRATION_SQL,
            SUITE_RECORD_IDS_MIGRATION_SQL,
            SUITE_DELIVERY_PROBES_MIGRATION_SQL,
            SUITE_VALIDATE_LINK_CHECKS_MIGRATION_SQL,
        ] {
            sqlx::raw_sql(migration).execute(&pool).await?;
        }
        ring::migrate(&pool).await?;
        Ok(Self {
            pool,
            _container: Arc::new(container),
        })
    }

    fn store(&self) -> PostgresSuiteLinkStore {
        PostgresSuiteLinkStore::new(self.pool.clone())
    }

    async fn tamper(&self, sql: &'static str, target: Uuid, donor: Uuid) -> TestResult {
        sqlx::query(sql)
            .bind(target)
            .bind(donor)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

impl Database for Postgres {
    type Keys = PostgresKeyRingStore;
    type Rows = SuiteSecretRows;

    fn key_store(&self) -> PostgresKeyRingStore {
        PostgresKeyRingStore::new(self.pool.clone())
    }

    fn rows(&self) -> SuiteSecretRows {
        SuiteSecretRows
    }

    async fn insert_link(
        &self,
        secrets: &SuiteSecrets<PostgresKeyRingStore>,
    ) -> Result<Uuid, SuiteServiceError> {
        let id = Uuid::now_v7();
        let store = self.store();
        let transaction = Mutex::new(with_system_writes(store.begin_transaction()).await?);
        secrets
            .store(async |keys| {
                let link = link(id, seal(&keys, id, LINK_SECRET, id.as_bytes())?);
                let mut transaction = transaction.lock().await;
                Ok(store
                    .insert_link_in_transaction(&mut transaction, &link)
                    .await?)
            })
            .await?;
        store.commit_transaction(transaction.into_inner()).await?;
        Ok(id)
    }

    async fn insert_request(
        &self,
        secrets: &SuiteSecrets<PostgresKeyRingStore>,
    ) -> Result<Uuid, SuiteServiceError> {
        let (id, owner) = (Uuid::now_v7(), Uuid::now_v7());
        let store = self.store();
        let transaction = Mutex::new(with_system_writes(store.begin_transaction()).await?);
        secrets
            .store(async |keys| {
                let verifier = seal(&keys, id, PKCE_VERIFIER, id.as_bytes())?;
                let request = request(id, owner, verifier);
                let mut transaction = transaction.lock().await;
                Ok(store
                    .create_request_in_transaction(&mut transaction, &request, Timestamp::now())
                    .await?)
            })
            .await?;
        secrets
            .store(async |keys| {
                let exchange = PreparedExchange {
                    link_id: Uuid::now_v7(),
                    secret: seal(&keys, id, LINK_SECRET, id.as_bytes())?,
                };
                let mut transaction = transaction.lock().await;
                Ok(store
                    .prepare_exchange_in_transaction(&mut transaction, id, owner, &exchange)
                    .await?)
            })
            .await?;
        store.commit_transaction(transaction.into_inner()).await?;
        Ok(id)
    }

    async fn sealed(&self, id: Uuid) -> TestResult<Sealed> {
        if let Some(link) = self.store().find_link(id).await? {
            return Ok(vec![(LINK_SECRET, link.secret)]);
        }
        let hash = state_hash(id);
        let request = self.store().find_request_by_state_hash(hash).await?;
        let request = request.ok_or("row missing")?;
        let exchange = request.exchange.ok_or("exchange missing")?;
        Ok(vec![
            (PKCE_VERIFIER, request.verifier),
            (LINK_SECRET, exchange.secret),
        ])
    }
}

/// Counts the rows and never seals one again.
struct WithoutReseal<R>(R);

impl<Step: Send, R: SealedRows<Step>> SealedRows<Step> for WithoutReseal<R> {
    type Cursor = R::Cursor;

    async fn count_by_version(
        &self,
        step: &mut Step,
    ) -> Result<BTreeMap<i32, u64>, ManagedKeyError> {
        self.0.count_by_version(step).await
    }

    async fn reseal(
        &self,
        _: &mut Step,
        _: &RingKeys,
        _: Option<&R::Cursor>,
        _: u32,
    ) -> Result<ResealBatch<R::Cursor>, ManagedKeyError> {
        Ok(ResealBatch {
            resealed: 0,
            unopenable: 0,
            next: None,
        })
    }
}

type Rotation<D, R> = KeyRotation<<D as Database>::Keys, R, NoLog>;

fn secrets<D: Database>(database: &D) -> TestResult<SuiteSecrets<D::Keys>> {
    Ok(SuiteSecrets::new(Some(ring::keys(database.key_store())?)))
}

async fn rotation<D, R>(keys: ManagedKeys<D::Keys>, rows: R) -> TestResult<Rotation<D, R>>
where
    D: Database,
    R: SealedRows<<D::Keys as KeyRingStore>::Step>,
{
    let rotation = KeyRotation::new(keys, rows, NoLog, RotationSchedule::default())?;
    rotation.start(at(0)).await?;
    Ok(rotation)
}

/// Far enough ahead that a key made by the clock of the store is past its activation wait.
fn at(seconds: i64) -> PassTime {
    PassTime::At(Timestamp::constant(4_000_000_000, 0) + SignedDuration::from_secs(seconds))
}

async fn states<D: Database>(database: &D) -> TestResult<Vec<(i32, KeyState)>> {
    let ring = ring::keys(database.key_store())?.ring().clone();
    let keys = database.key_store().load(&ring).await?;
    Ok(keys.iter().map(|key| (key.version, key.state)).collect())
}

/// Finishes one rotation while `rows` can be sealed again.
async fn rotate<D, R>(database: &D, rotation: &Rotation<D, R>) -> TestResult
where
    D: Database,
    R: SealedRows<<D::Keys as KeyRingStore>::Step>,
{
    let keys = ring::keys(database.key_store())?;
    keys.request_rotation().await?;
    for seconds in [0, FIVE_MINUTES, FIVE_MINUTES + DAY] {
        rotation.pass(at(seconds)).await?;
    }
    Ok(())
}

/// Opens every secret of a row and returns their key versions.
async fn opened<D: Database>(database: &D, id: Uuid) -> TestResult<Vec<i32>> {
    let secrets = secrets(database)?;
    let mut versions = Vec::new();
    for (field, payload) in database.sealed(id).await? {
        let plaintext = secrets.open(id, field, &payload).await?;
        assert_eq!(plaintext.as_deref(), Some(id.as_bytes().as_slice()));
        versions.push(payload.key_version);
    }
    Ok(versions)
}

async fn writes_during_a_rotation<D: Database>(database: D) -> TestResult {
    let keys = ring::keys(database.key_store())?;
    let rotation = rotation::<D, _>(keys.clone(), database.rows()).await?;
    let instance = SuiteSecrets::new(Some(keys.clone()));
    let mut rows = Vec::new();
    for _ in 0..ROWS_PAST_ONE_BATCH {
        rows.push(database.insert_link(&instance).await?);
    }
    let stop = Arc::new(AtomicBool::new(false));
    let mut writers = tokio::task::JoinSet::new();
    for _ in 0..WRITERS {
        let (database, stop) = (database.clone(), Arc::clone(&stop));
        let secrets = SuiteSecrets::new(Some(keys.clone()));
        writers.spawn(async move {
            let mut written = Vec::new();
            while !stop.load(Ordering::SeqCst) {
                written.push(database.insert_link(&secrets).await?);
                written.push(database.insert_request(&secrets).await?);
                tokio::task::yield_now().await;
            }
            Ok::<_, TestError>(written)
        });
    }
    tokio::task::yield_now().await;
    rotate(&database, &rotation).await?;
    for _ in 0..MAX_PASSES {
        if states(&database).await? == [(2, KeyState::Active)] {
            break;
        }
        keys.refresh().await?;
        rotation.pass(at(FIVE_MINUTES + DAY)).await?;
    }
    assert_eq!(states(&database).await?, [(2, KeyState::Active)]);
    stop.store(true, Ordering::SeqCst);
    for written in writers.join_all().await {
        rows.extend(written?);
    }
    for id in rows {
        assert!(opened(&database, id).await?.iter().all(|key| *key == 2));
    }
    Ok(())
}

async fn an_instance_with_an_old_cache<D: Database>(database: D) -> TestResult {
    let rotation = rotation::<D, _>(ring::keys(database.key_store())?, database.rows()).await?;
    let stale = secrets(&database)?;
    let before = database.insert_request(&stale).await?;
    rotate(&database, &rotation).await?;
    assert_eq!(states(&database).await?, [(2, KeyState::Active)]);
    let during = [
        database.insert_link(&stale).await?,
        database.insert_request(&stale).await?,
    ];
    for id in [before].into_iter().chain(during) {
        assert!(opened(&database, id).await?.iter().all(|key| *key == 2));
    }

    let reader = secrets(&database)?;
    let current = database.insert_link(&reader).await?;
    let lagging = secrets(&database)?;
    let [(field, payload)] = database
        .sealed(current)
        .await?
        .try_into()
        .map_err(|_| "row")?;
    rotate(&database, &rotation).await?;
    assert_eq!(lagging.open(current, field, &payload).await?, None);
    assert_eq!(opened(&database, current).await?, [3]);
    Ok(())
}

async fn a_rotation_without_reseal<D: Database>(database: D) -> TestResult {
    let instance = secrets(&database)?;
    let rotation = rotation::<D, _>(
        ring::keys(database.key_store())?,
        WithoutReseal(database.rows()),
    )
    .await?;
    let id = database.insert_request(&instance).await?;
    rotate(&database, &rotation).await?;
    assert_eq!(
        states(&database).await?,
        [(1, KeyState::Retiring), (2, KeyState::Active)]
    );
    assert_eq!(opened(&database, id).await?, [1, 1]);
    Ok(())
}

#[tokio::test]
async fn writes_during_a_rotation_keep_every_secret() -> TestResult {
    writes_during_a_rotation(InMemory::default()).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn writes_during_a_rotation_keep_every_secret_on_postgres() -> TestResult {
    writes_during_a_rotation(Postgres::start().await?).await
}

#[tokio::test]
async fn an_instance_that_never_refreshes_seals_and_opens_every_secret() -> TestResult {
    an_instance_with_an_old_cache(InMemory::default()).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_instance_that_never_refreshes_seals_and_opens_every_secret_on_postgres() -> TestResult {
    an_instance_with_an_old_cache(Postgres::start().await?).await
}

#[tokio::test]
async fn a_key_stays_while_its_secrets_are_not_sealed_again() -> TestResult {
    a_rotation_without_reseal(InMemory::default()).await
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_key_stays_while_its_secrets_are_not_sealed_again_on_postgres() -> TestResult {
    a_rotation_without_reseal(Postgres::start().await?).await
}

const TAMPERING: [&str; 3] = [
    "UPDATE suite_links SET secret_ciphertext='\\x'::bytea WHERE id=$1 AND $2 = $2",
    "UPDATE suite_links t SET secret_ciphertext=d.secret_ciphertext, secret_nonce=d.secret_nonce
     FROM suite_links d WHERE t.id=$1 AND d.id=$2",
    "UPDATE suite_links t SET secret_record_id=d.secret_record_id
     FROM suite_links d WHERE t.id=$1 AND d.id=$2",
];

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn tampered_secrets_do_not_open_and_are_not_sealed_again() -> TestResult {
    let database = Postgres::start().await?;
    let secrets = secrets(&database)?;
    let donor = database.insert_link(&secrets).await?;
    for sql in TAMPERING {
        let target = database.insert_link(&secrets).await?;
        assert_eq!(opened(&database, target).await?, [1]);
        database.tamper(sql, target, donor).await?;
        assert!(opened(&database, target).await.is_err(), "{sql}");
    }
    let rotation =
        rotation::<Postgres, _>(ring::keys(database.key_store())?, database.rows()).await?;
    rotate(&database, &rotation).await?;
    assert_eq!(opened(&database, donor).await?, [2]);
    assert_eq!(
        states(&database).await?,
        [(1, KeyState::Retiring), (2, KeyState::Active)]
    );
    Ok(())
}

struct OwnerIsSubject;

impl SuiteIdentitySource for OwnerIsSubject {
    async fn identity(&self, owner: Uuid) -> Result<SuiteIdentity, SuiteStoreError> {
        Ok(SuiteIdentity {
            subject: owner.to_string(),
            display_name: None,
        })
    }

    async fn identity_in_transaction(
        &self,
        _: &mut PgConnection,
        owner: Uuid,
    ) -> Result<SuiteIdentity, SuiteStoreError> {
        self.identity(owner).await
    }
}

impl SuiteReplaySource for OwnerIsSubject {
    async fn replay_since(
        &self,
        _: &mut PgConnection,
        _: Uuid,
        _: Date,
    ) -> Result<Vec<SuiteEvent>, SuiteStoreError> {
        Ok(Vec::new())
    }
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn the_link_api_with_an_old_cache_seals_with_the_current_key_on_postgres() -> TestResult {
    let database = Postgres::start().await?;
    let rotation =
        rotation::<Postgres, _>(ring::keys(database.key_store())?, database.rows()).await?;
    let mut config = SuiteConfig {
        public_api_url: Some("https://alpha.example/api/v1".into()),
        public_web_url: Some("https://alpha.example".into()),
        ..SuiteConfig::default()
    };
    let beta = PeerUrls::new("https://beta.example/api/v1", "https://beta.example");
    config.peers.insert("beta".into(), beta);
    let keys = ring::postgres_keys(&database.pool)?;
    keys.active_keys().await?;
    let settings = SuiteSettings::new("alpha", PEERS, CATALOG, &config, Some(keys))?;
    let limiter = Arc::new(baukit_ratelimit::InMemoryRateLimitStore::default());
    let api = PostgresSuite::builder(database.pool.clone(), settings, limiter)
        .identity(Arc::new(OwnerIsSubject))
        .replay(Arc::new(OwnerIsSubject))
        .build()?
        .api();
    rotate(&database, &rotation).await?;
    assert_eq!(states(&database).await?, [(2, KeyState::Active)]);

    let user = SuiteUser {
        id: Uuid::now_v7(),
        suite_subject: None,
        display_name: None,
    };
    let now = Timestamp::now();
    let start = LinkStartRequest {
        peer_app: "beta".into(),
        state_nonce: "nonce".into(),
        return_url: "https://alpha.example/suite/linked".into(),
    };
    let started = with_system_writes(api.start(user.clone(), start, now)).await?;
    let verifier_version: i32 =
        sqlx::query_scalar("SELECT verifier_key_version FROM suite_link_requests WHERE id = $1")
            .bind(started.request_id)
            .fetch_one(&database.pool)
            .await?;
    assert_eq!(verifier_version, 2);

    let authorization = AuthorizationRequest {
        client: "beta".into(),
        state: TOKEN.into(),
        code_challenge: pkce_challenge(TOKEN)?,
        hint: None,
        automatic: false,
    };
    let authorized = with_system_writes(api.authorize(user, authorization, now)).await?;
    let redirect = authorized.redirect_url;
    let code = url::Url::parse(&redirect)?
        .query_pairs()
        .find_map(|(name, value)| (name == "code").then(|| value.into_owned()))
        .ok_or("no code")?;
    let exchange = ExchangeRequest {
        client: "beta".into(),
        code,
        code_verifier: TOKEN.into(),
        initiator_link_id: Uuid::now_v7(),
        link_secret: TOKEN.into(),
        initiator_subject: "remote".into(),
        initiator_suite_subject: None,
        initiator_display_name: None,
    };
    let link = api.exchange(exchange, now).await?.link_id;
    let [(field, payload)] = database.sealed(link).await?.try_into().map_err(|_| "row")?;
    assert_eq!(payload.key_version, 2);
    let secret = secrets(&database)?.open(link, field, &payload).await?;
    assert_eq!(secret, Some(vec![0; 32]));
    Ok(())
}

fn state_hash(id: Uuid) -> [u8; 32] {
    let mut hash = [0; 32];
    for (target, source) in hash.iter_mut().zip(id.as_bytes()) {
        *target = *source;
    }
    hash
}

fn request(id: Uuid, owner: Uuid, verifier: EncryptedPayload) -> LinkRequest {
    let now = Timestamp::now();
    LinkRequest {
        id,
        user_id: owner,
        peer_app: "beta".into(),
        state_hash: state_hash(id),
        verifier,
        exchange: None,
        client_state_nonce: "nonce".into(),
        return_url: "https://example.test/".into(),
        link_id: None,
        expires_at: now + SignedDuration::from_mins(10),
        consumed_at: None,
        created_at: now,
    }
}

fn link(id: Uuid, secret: EncryptedPayload) -> SuiteLink {
    let now = Timestamp::now();
    SuiteLink {
        id,
        user_id: Uuid::now_v7(),
        peer_app: "beta".into(),
        role: LinkRole::Initiator,
        remote_link_id: Uuid::now_v7(),
        remote_subject: "remote".into(),
        remote_display_name: None,
        suite_subject: None,
        status: LinkStatus::Active,
        secret,
        sends: Vec::new(),
        receives: Vec::new(),
        share_xp: false,
        reward_mode: RewardMode::Native,
        delivery_health: DeliveryHealth::Healthy,
        consecutive_failures: 0,
        next_probe_at: None,
        failed_probes: 0,
        last_delivery_at: None,
        last_failure_at: None,
        last_failure_code: None,
        last_received_at: None,
        created_at: now,
        updated_at: now,
        revoked_at: None,
    }
}

/// PostgreSQL can answer before a poll reads the socket, so a single write that ended does not
/// show that there is no later point to drop it at.
const ENDED_IN_A_ROW: usize = 50;

/// Polls `write` at most `polls` times and then drops it. `true` when it ended before that.
async fn ends_within<F: Future>(polls: usize, write: F) -> bool {
    let mut write = pin!(write);
    let mut done = 0;
    poll_fn(|context| {
        done += 1;
        match write.as_mut().poll(context) {
            Poll::Ready(_) => Poll::Ready(true),
            Poll::Pending if done >= polls => Poll::Ready(false),
            Poll::Pending => Poll::Pending,
        }
    })
    .await
}

#[derive(Clone, Copy, Debug)]
enum GuardedWrite {
    Request,
    Exchange,
    Link,
}

struct Rows {
    owner: Uuid,
    request: LinkRequest,
    exchange: PreparedExchange,
    link: SuiteLink,
}

impl Rows {
    fn new(keys: &RingKeys, open_request: Uuid, owner: Uuid) -> TestResult<Self> {
        let id = Uuid::now_v7();
        Ok(Self {
            owner,
            request: request(
                id,
                Uuid::now_v7(),
                seal(keys, id, PKCE_VERIFIER, b"verifier")?,
            ),
            exchange: PreparedExchange {
                link_id: Uuid::now_v7(),
                secret: seal(keys, open_request, LINK_SECRET, b"secret")?,
            },
            link: link(id, seal(keys, id, LINK_SECRET, b"secret")?),
        })
    }

    async fn write(
        &self,
        kind: GuardedWrite,
        store: &PostgresSuiteLinkStore,
        connection: &mut PgConnection,
        open_request: Uuid,
    ) -> Result<(), SuiteStoreError> {
        match kind {
            GuardedWrite::Request => {
                store
                    .create_request_in_transaction(connection, &self.request, Timestamp::now())
                    .await
            }
            GuardedWrite::Exchange => {
                store
                    .prepare_exchange_in_transaction(
                        connection,
                        open_request,
                        self.owner,
                        &self.exchange,
                    )
                    .await
            }
            GuardedWrite::Link => {
                store
                    .insert_link_in_transaction(connection, &self.link)
                    .await
            }
        }
    }
}

const CALLER_WRITE: &str = "INSERT INTO caller_writes VALUES ('caller')";
const LEFT_BEHIND: &str = "SELECT (SELECT count(*) FROM caller_writes) \
     + (SELECT count(*) FROM suite_links) + (SELECT count(*) - 1 FROM suite_link_requests) \
     + (SELECT count(*) FROM suite_link_requests WHERE initiator_link_id IS NOT NULL)";

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_failed_or_dropped_write_leaves_the_transaction_to_its_caller() -> TestResult {
    let database = Postgres::start().await?;
    let pool = &database.pool;
    let keys = ring::keys(database.key_store())?;
    rotation::<Postgres, _>(keys.clone(), database.rows()).await?;
    sqlx::raw_sql("CREATE TABLE caller_writes (made_by text NOT NULL)")
        .execute(pool)
        .await?;
    let keys = keys.active_keys().await?;
    let store = database.store();
    let (open_request, owner) = (Uuid::now_v7(), Uuid::now_v7());
    let verifier = seal(&keys, open_request, PKCE_VERIFIER, b"verifier")?;
    let mut setup = with_system_writes(store.begin_transaction()).await?;
    store
        .create_request_in_transaction(
            &mut setup,
            &request(open_request, owner, verifier),
            Timestamp::now(),
        )
        .await?;
    setup.commit().await?;
    let rows = Rows::new(&keys, open_request, owner)?;

    for kind in [
        GuardedWrite::Request,
        GuardedWrite::Exchange,
        GuardedWrite::Link,
    ] {
        let mut aborted = pool.begin().await?;
        let broken = sqlx::query("SELECT 1 / 0").execute(&mut *aborted).await;
        assert!(broken.is_err());
        let written = rows.write(kind, &store, &mut aborted, open_request).await;
        assert!(written.is_err(), "{kind:?}");
        let late = sqlx::query(CALLER_WRITE).execute(&mut *aborted).await;
        assert!(late.is_err(), "{kind:?}");
        aborted.rollback().await?;

        let (mut polls, mut ended) = (1, 0);
        while ended < ENDED_IN_A_ROW {
            let mut transaction = pool.begin().await?;
            let write = rows.write(kind, &store, &mut transaction, open_request);
            let write_ended = ends_within(polls, write).await;
            sqlx::query(CALLER_WRITE).execute(&mut *transaction).await?;
            transaction.rollback().await?;
            let left: i64 = sqlx::query_scalar(LEFT_BEHIND).fetch_one(pool).await?;
            assert_eq!(left, 0, "{kind:?} dropped after {polls} polls");
            if write_ended {
                ended += 1;
            } else {
                ended = 0;
                polls += 1;
            }
        }
        assert!(polls > 2, "{kind:?} ended after {polls} polls");
    }
    Ok(())
}
