//! Every session survives a rotation of the data keys, in memory and on PostgreSQL.

use std::sync::atomic::AtomicBool;

use baukit_credential_vault::managed::{
    KeyRingStore, KeyRotation, KeyState, ManagedKeyError, ManagedKeys, MemoryKeyRingStep, PassTime,
    PostgresKeyRingStore, ResealBatch, RingKeys, RotationSchedule, SealedRows,
};
use sqlx::PgPool;

use super::{
    super::{
        BrowserSessionRows,
        ring_tests::{self, NoLog},
        store::PostgresSessionStore,
    },
    *,
};

const FIVE_MINUTES: i64 = 5 * 60;
const DAY: i64 = 24 * 60 * 60;
const BROWSERS: usize = 4;
const MAX_PASSES: usize = 50;

#[derive(Clone)]
struct MemorySessionRows(Arc<Mutex<BTreeMap<Uuid, SessionRow>>>);

impl SealedRows<MemoryKeyRingStep> for MemorySessionRows {
    type Cursor = Uuid;

    async fn count_by_version(
        &self,
        _: &mut MemoryKeyRingStep,
    ) -> Result<BTreeMap<i32, u64>, ManagedKeyError> {
        let mut counts = BTreeMap::new();
        for row in self.0.lock().await.values() {
            if let Some(tokens) = &row.tokens {
                *counts.entry(tokens.key_version).or_default() += 1;
            }
        }
        Ok(counts)
    }

    async fn reseal(
        &self,
        _: &mut MemoryKeyRingStep,
        keys: &RingKeys,
        after: Option<&Uuid>,
        limit: u32,
    ) -> Result<ResealBatch<Uuid>, ManagedKeyError> {
        let mut rows = self.0.lock().await;
        let due: Vec<_> = rows
            .values()
            .filter(|row| after.is_none_or(|after| row.id > *after))
            .filter_map(|row| Some((row.id, row.subject.clone(), row.tokens.clone()?)))
            .filter(|(_, _, tokens)| tokens.key_version < keys.active_version())
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .collect();
        let mut batch = ResealBatch::after_rows(&due, limit, |(id, _, _)| *id);
        for (id, subject, tokens) in due {
            match crypto::seal_again(keys, id, &subject, &tokens)? {
                Some(sealed) => {
                    if let Some(row) = rows.get_mut(&id) {
                        row.tokens = Some(sealed);
                    }
                    batch.resealed += 1;
                }
                None => batch.unopenable += 1,
            }
        }
        Ok(batch)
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

/// One database, its sealed rows and instances of the service on it.
trait Database: Sized {
    type Store: SessionStore;
    type Rows: SealedRows<<<Self::Store as SessionStore>::Keys as KeyRingStore>::Step>
        + Clone
        + 'static;

    fn key_store(&self) -> <Self::Store as SessionStore>::Keys;
    fn rows(&self) -> Self::Rows;
    /// A store with a key cache of its own, as another instance has it.
    fn store(&self) -> Result<Self::Store, TestError>;
}

struct InMemory {
    keys: MemoryKeyRingStore,
    rows: Arc<Mutex<BTreeMap<Uuid, SessionRow>>>,
}

impl InMemory {
    fn new() -> Self {
        Self {
            keys: MemoryKeyRingStore::new(),
            rows: Arc::default(),
        }
    }
}

impl Database for InMemory {
    type Store = MemoryStore;
    type Rows = MemorySessionRows;

    fn key_store(&self) -> MemoryKeyRingStore {
        self.keys.clone()
    }

    fn rows(&self) -> MemorySessionRows {
        MemorySessionRows(Arc::clone(&self.rows))
    }

    fn store(&self) -> Result<MemoryStore, TestError> {
        Ok(MemoryStore {
            rows: Arc::clone(&self.rows),
            failing_commits: Arc::default(),
            lost_commits: Arc::default(),
            hanging_commits: Arc::default(),
            slow_commits: Arc::default(),
            failing_answers: AtomicUsize::default(),
            silent: Arc::default(),
            clock: Arc::new(FakeClock::new()),
            away: Arc::default(),
            connections: connection_pool(),
            ring: self.keys.clone(),
            keys: ring_tests::keys(self.keys.clone())?,
        })
    }
}

struct Postgres(PgPool);

impl Database for Postgres {
    type Store = PostgresSessionStore;
    type Rows = BrowserSessionRows;

    fn key_store(&self) -> PostgresKeyRingStore {
        PostgresKeyRingStore::new(self.0.clone())
    }

    fn rows(&self) -> BrowserSessionRows {
        BrowserSessionRows
    }

    fn store(&self) -> Result<PostgresSessionStore, TestError> {
        let keys = ring_tests::keys(self.key_store())?;
        Ok(PostgresSessionStore::new(self.0.clone(), keys))
    }
}

struct Instance<D: Database> {
    app: Router,
    keys: ManagedKeys<<D::Store as SessionStore>::Keys>,
}

impl<D: Database> Instance<D> {
    fn new(database: &D) -> Result<Self, TestError> {
        let store = database.store()?;
        let keys = store.keys().clone();
        let state = BrowserSessionState::from_parts(
            local_config()?.with_insecure_local_cookie(true),
            &http_options(&[WEB_ORIGIN])?,
            Arc::new(store),
            Arc::new(FakeIdp::default()),
            Arc::new(FakeClock::new()),
            Arc::new(RecordingLimiter::default()),
        )?;
        Ok(Self {
            app: router(state),
            keys,
        })
    }

    async fn started(database: &D) -> Result<(Self, Rotation<D, D::Rows>), TestError> {
        let instance = Self::new(database)?;
        let rotation = instance.rotation(database.rows())?;
        rotation.start(at(0)?).await?;
        Ok((instance, rotation))
    }

    fn rotation<R>(&self, rows: R) -> Result<Rotation<D, R>, TestError>
    where
        R: SealedRows<<<D::Store as SessionStore>::Keys as KeyRingStore>::Step>,
    {
        let schedule = RotationSchedule::default();
        Ok(KeyRotation::new(self.keys.clone(), rows, NoLog, schedule)?)
    }
}

type Rotation<D, R> = KeyRotation<<<D as Database>::Store as SessionStore>::Keys, R, NoLog>;

fn at(seconds: i64) -> Result<PassTime, TestError> {
    let start = Timestamp::from_second(1_800_000_000)?;
    Ok(PassTime::At(start + SignedDuration::from_secs(seconds)))
}

async fn states<D: Database>(database: &D) -> Result<Vec<(i32, KeyState)>, TestError> {
    let ring = ring_tests::keys(database.key_store())?.ring().clone();
    let keys = database.key_store().load(&ring).await?;
    Ok(keys.iter().map(|key| (key.version, key.state)).collect())
}

/// The key versions that a row uses.
async fn versions<D: Database>(database: &D) -> Result<Vec<i32>, TestError> {
    let store = database.key_store();
    let ring = ring_tests::keys(database.key_store())?.ring().clone();
    let mut step = store.begin(&ring, PassTime::StoreClock).await?;
    let counts = database.rows().count_by_version(&mut step).await?;
    Ok(counts.into_keys().collect())
}

async fn rotate<D, R>(instance: &Instance<D>, rotation: &Rotation<D, R>) -> TestResult
where
    D: Database,
    R: SealedRows<<<D::Store as SessionStore>::Keys as KeyRingStore>::Step>,
{
    instance.keys.request_rotation().await?;
    for seconds in [0, FIVE_MINUTES, FIVE_MINUTES + DAY] {
        rotation.pass(at(seconds)?).await?;
    }
    Ok(())
}

async fn sign_in(app: &Router) -> Result<String, TestError> {
    let response = send(app, request("exchange", None, Some(&exchange_body()))?).await?;
    assert_eq!(response.status(), StatusCode::OK);
    cookie_pair(&set_cookie(&response).ok_or("exchange set no cookie")?)
}

async fn refresh_once(app: &Router, cookie: &str) -> Result<String, TestError> {
    let response = send(app, request("refresh", Some(cookie), None)?).await?;
    assert_eq!(response.status(), StatusCode::OK);
    cookie_pair(&set_cookie(&response).ok_or("refresh set no cookie")?)
}

async fn requests_during_a_rotation<D: Database>(database: D) -> TestResult {
    let (instance, rotation) = Instance::started(&database).await?;
    let idle = sign_in(&instance.app).await?;
    let stop = Arc::new(AtomicBool::new(false));
    let mut browsers = tokio::task::JoinSet::new();
    for _ in 0..BROWSERS {
        let (app, stop) = (instance.app.clone(), Arc::clone(&stop));
        browsers.spawn(async move {
            let mut cookie = sign_in(&app).await?;
            while !stop.load(Ordering::SeqCst) {
                cookie = refresh_once(&app, &cookie).await?;
                tokio::task::yield_now().await;
            }
            Ok::<_, TestError>(cookie)
        });
    }
    rotate(&instance, &rotation).await?;
    for _ in 0..MAX_PASSES {
        if states(&database).await? == [(2, KeyState::Active)] {
            break;
        }
        rotation.pass(at(FIVE_MINUTES + DAY)?).await?;
    }
    stop.store(true, Ordering::SeqCst);
    let mut cookies = vec![idle];
    for cookie in browsers.join_all().await {
        cookies.push(cookie?);
    }
    assert_eq!(states(&database).await?, [(2, KeyState::Active)]);
    assert_eq!(versions(&database).await?, [2]);
    let other = Instance::new(&database)?;
    for cookie in cookies {
        refresh_once(&other.app, &cookie).await?;
    }
    Ok(())
}

async fn an_instance_with_an_old_cache<D: Database>(database: D) -> TestResult {
    let (instance, rotation) = Instance::started(&database).await?;
    let stale = Instance::new(&database)?;
    let before = sign_in(&stale.app).await?;
    rotate(&instance, &rotation).await?;
    assert_eq!(states(&database).await?, [(2, KeyState::Active)]);

    let during = sign_in(&stale.app).await?;
    let before = refresh_once(&stale.app, &before).await?;
    for cookie in [before, during] {
        refresh_once(&instance.app, &cookie).await?;
    }
    assert_eq!(versions(&database).await?, [2]);
    Ok(())
}

async fn a_rotation_without_reseal<D: Database>(database: D) -> TestResult {
    let (instance, _) = Instance::started(&database).await?;
    let rotation = instance.rotation(WithoutReseal(database.rows()))?;
    let cookie = sign_in(&instance.app).await?;
    rotate(&instance, &rotation).await?;
    assert_eq!(
        states(&database).await?,
        [(1, KeyState::Retiring), (2, KeyState::Active)]
    );
    refresh_once(&instance.app, &cookie).await?;
    Ok(())
}

async fn ended_sessions<D: Database>(database: D) -> TestResult {
    let (instance, _) = Instance::started(&database).await?;
    let rotation = instance.rotation(WithoutReseal(database.rows()))?;
    let first = sign_in(&instance.app).await?;
    let second = refresh_once(&instance.app, &first).await?;
    refresh_once(&instance.app, &second).await?;
    let reused = send(&instance.app, request("refresh", Some(&first), None)?).await?;
    assert_eq!(reused.status(), StatusCode::UNAUTHORIZED);
    assert!(versions(&database).await?.is_empty());
    rotate(&instance, &rotation).await?;
    assert_eq!(states(&database).await?, [(2, KeyState::Active)]);
    Ok(())
}

async fn postgres() -> Result<(baukit_test::PostgresTestContainer, Postgres), TestError> {
    let migrations = ring_tests::migrations()?;
    let fixture = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    Ok((fixture, Postgres(pool)))
}

#[tokio::test]
async fn requests_during_a_rotation_keep_every_session() -> TestResult {
    requests_during_a_rotation(InMemory::new()).await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn requests_during_a_rotation_keep_every_session_on_postgres() -> TestResult {
    let (_fixture, database) = postgres().await?;
    requests_during_a_rotation(database).await
}

#[tokio::test]
async fn an_instance_that_never_refreshes_serves_every_session() -> TestResult {
    an_instance_with_an_old_cache(InMemory::new()).await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_instance_that_never_refreshes_serves_every_session_on_postgres() -> TestResult {
    let (_fixture, database) = postgres().await?;
    an_instance_with_an_old_cache(database).await
}

#[tokio::test]
async fn a_key_stays_while_its_sessions_are_not_sealed_again() -> TestResult {
    a_rotation_without_reseal(InMemory::new()).await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_key_stays_while_its_sessions_are_not_sealed_again_on_postgres() -> TestResult {
    let (_fixture, database) = postgres().await?;
    a_rotation_without_reseal(database).await
}

#[tokio::test]
async fn rotated_and_revoked_sessions_keep_no_key() -> TestResult {
    ended_sessions(InMemory::new()).await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn rotated_and_revoked_sessions_keep_no_key_on_postgres() -> TestResult {
    let (_fixture, database) = postgres().await?;
    ended_sessions(database).await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_new_instance_with_one_connection_reads_its_keys_before_the_transaction() -> TestResult {
    let (fixture, database) = postgres().await?;
    Instance::started(&database).await?;
    let single = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(1))
        .connect(fixture.connection_url())
        .await?;
    let single = Postgres(single);
    let cookie = sign_in(&Instance::new(&single)?.app).await?;
    refresh_once(&Instance::new(&single)?.app, &cookie).await?;
    Ok(())
}
