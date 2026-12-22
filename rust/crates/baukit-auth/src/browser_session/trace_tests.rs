//! F-11 in model shape: the BffSessionFamily trace test.
//!
//! Three tabs share one cookie jar and send refreshes one at a time through the
//! real router, store protocol and service. The IdP rotates on every refresh
//! and revokes the family when a rotated token comes back, like Keycloak's reuse
//! detection. A lost response is a request the browser aborts after the IdP
//! rotated; the jar keeps the old cookie. Each refresh logs the model steps the
//! driver observed: `Begin`, then `Replay`, or `IdpRefresh` and `CommitStore`.
//! With `BAUKIT_TRACE_DIR` set, every seed writes
//! `BffSessionFamily/bff_session_trace-<seed>.ndjson`, and
//! `models/trace-check.sh` checks it against `BffSessionFamilyTrace.tla`.
use std::sync::atomic::AtomicBool;

use baukit_trace::{SelectedTraceSink, TraceRun, TraceSink as _};

use super::{
    super::{
        SessionTrace,
        trace::lines::{self, Browser},
    },
    *,
};

const TABS: [&str; 3] = ["t1", "t2", "t3"];
const SEEDS: u64 = 10;
const STEPS: usize = 30;
/// `MaxRows` in `BffSessionFamilyTrace.cfg`.
const MAX_ROWS: usize = 64;
/// How long a lost response keeps the IdP call in flight.
const IN_FLIGHT: Duration = Duration::from_millis(30);
const POLL: Duration = Duration::from_millis(2);
const SETTLE_POLLS: u32 = 100;

/// An IdP with one live refresh token per family, `refresh-<serial>`.
#[derive(Default)]
struct ReuseDetectingIdp {
    serial: StdMutex<u64>,
    revoked: AtomicBool,
    calls: AtomicUsize,
    slow: AtomicBool,
}

impl ReuseDetectingIdp {
    fn serial(&self) -> u64 {
        self.serial.lock().map(|serial| *serial).unwrap_or(u64::MAX)
    }

    fn tokens(serial: u64) -> TokenSet {
        TokenSet {
            access_token: Zeroizing::new(format!("access-{serial}")),
            expires_in: ACCESS_LIFETIME,
            refresh_token: Some(Zeroizing::new(format!("refresh-{serial}"))),
            refresh_expires_in: None,
            id_token: Some(Zeroizing::new(format!("id:{SUBJECT}"))),
        }
    }

    fn rotate(&self, refresh_token: &str) -> Result<TokenSet, IdpError> {
        let mut serial = self
            .serial
            .lock()
            .map_err(|_| IdpError::InvalidResponse("poisoned"))?;
        if self.revoked.load(Ordering::SeqCst) || refresh_token != format!("refresh-{serial}") {
            self.revoked.store(true, Ordering::SeqCst);
            return Err(IdpError::InvalidGrant);
        }
        *serial += 1;
        Ok(Self::tokens(*serial))
    }
}

impl IdentityProvider for ReuseDetectingIdp {
    fn exchange(
        &self,
        _code: &str,
        _code_verifier: &str,
        _redirect_uri: &str,
    ) -> impl Future<Output = Result<TokenSet, IdpError>> + Send {
        if let Ok(mut serial) = self.serial.lock() {
            *serial = 0;
        }
        self.revoked.store(false, Ordering::SeqCst);
        std::future::ready(Ok(Self::tokens(0)))
    }

    async fn refresh(&self, refresh_token: &str) -> Result<TokenSet, IdpError> {
        let rotated = self.rotate(refresh_token);
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.slow.load(Ordering::SeqCst) {
            tokio::time::sleep(IN_FLIGHT).await;
        }
        rotated
    }

    fn revoke(&self, _refresh_token: &str) -> impl Future<Output = Result<(), IdpError>> + Send {
        self.revoked.store(true, Ordering::SeqCst);
        std::future::ready(Ok(()))
    }

    fn subject(&self, id_token: &str) -> impl Future<Output = Result<String, IdpError>> + Send {
        std::future::ready(
            id_token
                .strip_prefix("id:")
                .map(str::to_owned)
                .ok_or(IdpError::InvalidResponse("bad id token")),
        )
    }

    fn end_session_url(&self, _id_token: Option<&str>) -> Option<String> {
        None
    }
}

#[tokio::test]
async fn bff_session_trace_matches_the_idp() -> TestResult {
    for seed in 1..=SEEDS {
        let sink = SelectedTraceSink::from_env(TraceRun::new("bff_session_trace", seed)?);
        Machine::new(seed, &sink).await?.run().await?;
        sink.finish().await?;
    }
    Ok(())
}

struct Machine<'a> {
    sink: &'a SelectedTraceSink,
    random: Random,
    app: Router,
    store: Arc<MemoryStore>,
    idp: Arc<ReuseDetectingIdp>,
    jar: String,
    family: Uuid,
    /// The model's row number of the jar's cookie.
    cookie: usize,
    logged_out: bool,
}

impl<'a> Machine<'a> {
    async fn new(seed: u64, sink: &'a SelectedTraceSink) -> Result<Self, TestError> {
        let store = Arc::new(MemoryStore::new().await?);
        let idp = Arc::new(ReuseDetectingIdp::default());
        let state = BrowserSessionState::from_parts(
            local_config()?.with_insecure_local_cookie(true),
            &http_options(&[WEB_ORIGIN])?,
            Arc::clone(&store),
            Arc::clone(&idp),
            Arc::new(FakeClock::new()),
            Arc::new(RecordingLimiter::default()),
        )?;
        let app = router(state);
        let response = send(&app, request("exchange", None, Some(&exchange_body()))?).await?;
        let jar = cookie_pair(&set_cookie(&response).ok_or("exchange set no cookie")?)?;
        let family = store
            .snapshot()
            .await
            .values()
            .next()
            .ok_or("exchange stored no row")?
            .family_id;
        Ok(Self {
            sink,
            random: Random(seed),
            app,
            store,
            idp,
            jar,
            family,
            cookie: 1,
            logged_out: false,
        })
    }

    async fn run(mut self) -> TestResult {
        for _ in 0..STEPS {
            if self.logged_out || self.rows().await >= MAX_ROWS - 1 {
                break;
            }
            let tab = TABS[self.random.below(TABS.len())];
            if self.random.below(4) == 0 {
                self.lost_refresh(tab).await?;
            } else {
                self.refresh(tab).await?;
            }
        }
        assert!(
            !self.logged_out,
            "seed {}: an honest browser was logged out",
            self.random.0
        );
        Ok(())
    }

    async fn rows(&self) -> usize {
        self.store.snapshot().await.len()
    }

    fn idp_cur(&self) -> Result<i64, TestError> {
        Ok(i64::try_from(self.idp.serial())? + 1)
    }

    async fn refresh(&mut self, tab: &str) -> TestResult {
        let rows = self.rows().await;
        let calls = self.idp.calls.load(Ordering::SeqCst);
        let response = refreshed_with(&self.app, &self.jar).await?;
        self.trace_begin(tab, rows).await?;
        self.logged_out = response.status == StatusCode::UNAUTHORIZED;
        let logged_out = self.logged_out;
        if self.idp.calls.load(Ordering::SeqCst) == calls {
            let access = response.status == StatusCode::OK;
            lines::replay(self.sink, tab, self.family, access, logged_out).await;
            return Ok(());
        }
        let idp_cur = self.idp_cur()?;
        lines::idp_refresh(self.sink, tab, self.family, Some(idp_cur), logged_out).await;
        if logged_out {
            return Ok(());
        }
        if let Some(set_cookie) = response.set_cookie {
            self.jar = cookie_pair(&set_cookie)?;
            self.cookie = rows + 1;
        }
        self.trace_commit(tab, true).await
    }

    /// The browser gives up on the response once the IdP rotated.
    async fn lost_refresh(&mut self, tab: &str) -> TestResult {
        let rows = self.rows().await;
        let calls = self.idp.calls.load(Ordering::SeqCst);
        self.idp.slow.store(true, Ordering::SeqCst);
        let app = self.app.clone();
        let jar = self.jar.clone();
        let request = tokio::spawn(async move { refreshed_with(&app, &jar).await });
        self.trace_begin(tab, rows).await?;
        let mut called = false;
        for _ in 0..SETTLE_POLLS {
            if request.is_finished() || self.idp.calls.load(Ordering::SeqCst) > calls {
                called = self.idp.calls.load(Ordering::SeqCst) > calls;
                break;
            }
            tokio::time::sleep(POLL).await;
        }
        request.abort();
        let finished = request.await;
        self.idp.slow.store(false, Ordering::SeqCst);
        if !called {
            let response =
                finished.map_err(|error| format!("replay request failed: {error}"))??;
            self.logged_out = response.status == StatusCode::UNAUTHORIZED;
            let (access, logged_out) = (response.status == StatusCode::OK, self.logged_out);
            lines::replay(self.sink, tab, self.family, access, logged_out).await;
            return Ok(());
        }
        let idp_cur = self.idp_cur()?;
        let logged_out = self.idp.revoked.load(Ordering::SeqCst);
        self.logged_out = logged_out;
        lines::idp_refresh(self.sink, tab, self.family, Some(idp_cur), logged_out).await;
        if logged_out {
            return Ok(());
        }
        for _ in 0..SETTLE_POLLS {
            if self.rows().await > rows {
                break;
            }
            tokio::time::sleep(POLL).await;
        }
        self.trace_commit(tab, false).await
    }

    /// `rows` is the store's row count before the request.
    async fn trace_begin(&self, tab: &str, rows: usize) -> TestResult {
        let (cookie, nrows) = (i64::try_from(self.cookie)?, i64::try_from(rows)?);
        lines::begin(self.sink, tab, self.family, cookie, nrows).await;
        Ok(())
    }

    async fn trace_commit(&self, tab: &str, delivered: bool) -> TestResult {
        let nrows = i64::try_from(self.rows().await)?;
        let cookie = i64::try_from(self.cookie)?;
        let browser = Browser { delivered, cookie };
        lines::commit_store(self.sink, tab, self.family, nrows, Some(browser)).await;
        Ok(())
    }
}

/// The production path: the service emits through an attached
/// [`SessionTrace`], and this test only plays the browser. With
/// `BAUKIT_TRACE_DIR` set, every seed writes
/// `BffSessionFamily/bff_session_service-<seed>.ndjson`.
#[tokio::test]
async fn bff_session_service_trace_matches_the_model() -> TestResult {
    for seed in 1..=SEEDS {
        let sink = SelectedTraceSink::from_env(TraceRun::new("bff_session_service", seed)?);
        let trace = SessionTrace::from_sink(sink);
        Browser3::new(seed, trace.clone()).await?.run().await?;
        trace.finish().await?;
    }
    Ok(())
}

/// Three tabs and one cookie jar against a traced state. Nothing here logs.
struct Browser3 {
    random: Random,
    clock: Arc<FakeClock>,
    app: Router,
    idp: Arc<ReuseDetectingIdp>,
    store: Arc<MemoryStore>,
    jar: String,
}

impl Browser3 {
    async fn new(seed: u64, trace: SessionTrace) -> Result<Self, TestError> {
        let store = Arc::new(MemoryStore::new().await?);
        let idp = Arc::new(ReuseDetectingIdp::default());
        let clock = Arc::new(FakeClock::new());
        let state = BrowserSessionState::from_parts(
            local_config()?.with_insecure_local_cookie(true),
            &http_options(&[WEB_ORIGIN])?,
            Arc::clone(&store),
            Arc::clone(&idp),
            Arc::clone(&clock),
            Arc::new(RecordingLimiter::default()),
        )?
        .with_trace(trace)?;
        let app = router(state);
        let response = send(&app, request("exchange", None, Some(&exchange_body()))?).await?;
        let jar = cookie_pair(&set_cookie(&response).ok_or("exchange set no cookie")?)?;
        Ok(Self {
            random: Random(seed),
            clock,
            app,
            idp,
            store,
            jar,
        })
    }

    async fn run(mut self) -> TestResult {
        for _ in 0..STEPS {
            if self.store.snapshot().await.len() >= MAX_ROWS - 1 {
                break;
            }
            let response = if self.random.below(4) == 0 {
                self.lost_refresh().await?
            } else {
                Some(refreshed_with(&self.app, &self.jar).await?)
            };
            let Some(response) = response else { continue };
            assert_ne!(
                response.status,
                StatusCode::UNAUTHORIZED,
                "seed {}: an honest browser was logged out",
                self.random.0
            );
            if let Some(set_cookie) = response.set_cookie {
                self.jar = cookie_pair(&set_cookie)?;
            }
        }
        Ok(())
    }

    /// Aborts the request once the IdP rotated; `None` when it was aborted.
    async fn lost_refresh(&self) -> Result<Option<Refreshed>, TestError> {
        let calls = self.idp.calls.load(Ordering::SeqCst);
        self.idp.slow.store(true, Ordering::SeqCst);
        let (app, jar) = (self.app.clone(), self.jar.clone());
        let request = tokio::spawn(async move { refreshed_with(&app, &jar).await });
        for _ in 0..SETTLE_POLLS {
            if request.is_finished() || self.idp.calls.load(Ordering::SeqCst) > calls {
                break;
            }
            tokio::time::sleep(POLL).await;
        }
        let called = self.idp.calls.load(Ordering::SeqCst) > calls;
        if called {
            request.abort();
        }
        let finished = request.await;
        self.idp.slow.store(false, Ordering::SeqCst);
        if called {
            return Ok(None);
        }
        Ok(Some(finished.map_err(|error| {
            format!("replay request failed: {error}")
        })??))
    }
}

/// The grace lapse paths, one per seed. Seed 1: a response is lost and the
/// old cookie comes back after the grace window, so the service
/// recovers the head. Seed 2: it comes back after `LOST_RESPONSE_CAP`, so the
/// family is revoked. Seed 3: the response of the recovery is lost too, the old
/// cookie gets a grace replay and then recovers the next head. With `BAUKIT_TRACE_DIR` set, each seed writes
/// `BffSessionFamily/bff_session_lapse-<seed>.ndjson`.
#[tokio::test]
async fn bff_session_grace_lapse_trace_matches_the_model() -> TestResult {
    for (seed, wait, losses, recovered) in [
        (1, SignedDuration::from_secs(30), 1, true),
        (2, SignedDuration::from_mins(6), 1, false),
        (3, SignedDuration::from_secs(30), 2, true),
    ] {
        let sink = SelectedTraceSink::from_env(TraceRun::new("bff_session_lapse", seed)?);
        let trace = SessionTrace::from_sink(sink);
        let browser = Browser3::new(seed, trace.clone()).await?;
        for _ in 0..losses {
            let lost = refreshed_with(&browser.app, &browser.jar).await?;
            assert!(lost.set_cookie.is_some(), "the refresh rotates");
            let replayed = refreshed_with(&browser.app, &browser.jar).await?;
            assert_eq!(replayed.status, StatusCode::OK);
            assert!(replayed.set_cookie.is_none(), "the head is in its grace");
            browser.clock.advance(wait);
        }
        let retried = refreshed_with(&browser.app, &browser.jar).await?;
        if recovered {
            assert_eq!(retried.status, StatusCode::OK);
            let head = cookie_pair(&retried.set_cookie.ok_or("no recovered cookie")?)?;
            assert_eq!(
                refreshed_with(&browser.app, &head).await?.status,
                StatusCode::OK
            );
        } else {
            assert_eq!(retried.status, StatusCode::UNAUTHORIZED);
        }
        trace.finish().await?;
    }
    Ok(())
}

/// Two refreshes of one cookie in flight at once take tabs t1 and t2. The
/// first rotates; the second waits for its turn and gets a grace replay. With
/// `BAUKIT_TRACE_DIR` set the trace stays there as
/// `BffSessionFamily/bff_session_concurrent-1.ndjson`.
#[tokio::test]
async fn bff_session_concurrent_refreshes_take_two_tabs() -> TestResult {
    let env_dir = std::env::var_os("BAUKIT_TRACE_DIR").filter(|dir| !dir.is_empty());
    let dir = env_dir.clone().map_or_else(
        || std::env::temp_dir().join(format!("bff-concurrent-{}", Uuid::new_v4())),
        std::path::PathBuf::from,
    );
    let run = || TraceRun::new("bff_session_concurrent", 1);
    let trace = SessionTrace::from_sink(SelectedTraceSink::from_dir(Some(dir.as_os_str()), run()?));
    let browser = Browser3::new(1, trace.clone()).await?;
    browser.idp.slow.store(true, Ordering::SeqCst);
    let (app, jar) = (browser.app.clone(), browser.jar.clone());
    let first = tokio::spawn(async move { refreshed_with(&app, &jar).await });
    let (app, jar) = (browser.app.clone(), browser.jar.clone());
    let second = tokio::spawn(async move { refreshed_with(&app, &jar).await });
    let (first, second) = (first.await??, second.await??);
    trace.finish().await?;
    assert_eq!(first.status, StatusCode::OK);
    assert_eq!(second.status, StatusCode::OK);
    let lines = std::fs::read_to_string(run()?.file_path(&dir, "BffSessionFamily"))?;
    if env_dir.is_none() {
        std::fs::remove_dir_all(&dir)?;
    }
    let tabs: Vec<&str> = ["\"tab\":\"t1\"", "\"tab\":\"t2\""]
        .into_iter()
        .filter(|tab| lines.contains(tab))
        .collect();
    assert_eq!(tabs.len(), 2, "both tabs appear in {lines}");
    Ok(())
}

/// Every way a browser leaves a family, one per seed: a logout, a logout with the cookie that a
/// lost response left behind, the same one past the grace window, a second sign-in, a logout with
/// an old cookie after the browser used its new one, and one past `LOST_RESPONSE_CAP`. With
/// `BAUKIT_TRACE_DIR` set, each seed writes `BffSessionFamily/bff_session_end-<seed>.ndjson`.
#[tokio::test]
async fn bff_session_end_trace_matches_the_model() -> TestResult {
    let browser = EndingBrowser::start(1).await?;
    assert_eq!(browser.logout(&browser.head).await?, StatusCode::NO_CONTENT);
    browser.assert_families(0, StatusCode::UNAUTHORIZED).await?;

    let browser = EndingBrowser::start(2).await?;
    browser.logout(&browser.predecessor).await?;
    browser.assert_families(0, StatusCode::UNAUTHORIZED).await?;

    let browser = EndingBrowser::start(3).await?;
    browser.inner.clock.advance(SignedDuration::from_secs(30));
    browser.logout(&browser.predecessor).await?;
    browser.assert_families(0, StatusCode::UNAUTHORIZED).await?;

    let browser = EndingBrowser::start(4).await?;
    let second = sign_in(&browser.inner.app, Some(&browser.head)).await?;
    let refreshed = refreshed_with(&browser.inner.app, &second).await?;
    assert_eq!(refreshed.status, StatusCode::OK);
    browser.assert_families(1, StatusCode::UNAUTHORIZED).await?;

    let mut browser = EndingBrowser::start(5).await?;
    let used = refreshed_with(&browser.inner.app, &browser.head).await?;
    browser.head = cookie_pair(&used.set_cookie.ok_or("the second refresh rotates")?)?;
    browser.inner.clock.advance(SignedDuration::from_secs(30));
    browser.logout(&browser.predecessor).await?;
    browser.assert_families(0, StatusCode::UNAUTHORIZED).await?;

    let browser = EndingBrowser::start(6).await?;
    browser.inner.clock.advance(SignedDuration::from_mins(6));
    browser.logout(&browser.predecessor).await?;
    browser.assert_families(0, StatusCode::UNAUTHORIZED).await
}

/// Commits that fail after the IdP rotated. Seed 1: two tabs refresh with one cookie, and the
/// first one's commit fails once. Seed 2: a recovery does the same. Seed 3: no commit works while
/// the browser waits, and it logs out before a later one. With `BAUKIT_TRACE_DIR` set, each seed
/// writes `BffSessionFamily/bff_session_failed_commit-<seed>.ndjson`.
#[tokio::test(start_paused = true)]
async fn bff_session_failed_commit_trace_matches_the_model() -> TestResult {
    for seed in 1..=3 {
        let run = TraceRun::new("bff_session_failed_commit", seed)?;
        let trace = SessionTrace::from_sink(SelectedTraceSink::from_env(run));
        let browser = Browser3::new(seed, trace.clone()).await?;
        let refresh = || refreshed_with(&browser.app, &browser.jar);
        if seed == 2 {
            refresh().await?;
            browser.clock.advance(SignedDuration::from_secs(30));
        }
        let failures = if seed == 3 { 3 } else { 1 };
        let failing = &browser.store.failing_commits;
        failing.store(failures, Ordering::SeqCst);
        if seed == 3 {
            assert_eq!(refresh().await?.status, StatusCode::SERVICE_UNAVAILABLE);
            let logout = request("logout", Some(&browser.jar), None)?;
            send(&browser.app, logout).await?;
        } else {
            let (first, second) = tokio::join!(refresh(), refresh());
            assert_eq!(first?.status, StatusCode::OK);
            assert_eq!(second?.status, StatusCode::OK);
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
        trace.finish().await?;
    }
    Ok(())
}

/// The first commit after the IdP rotated fails twice, a second tab waits meanwhile, and the browser
/// uses the new cookie before that tab looks again. Seed 1 rotates the head and seed 2 recovers one.
/// With `BAUKIT_TRACE_DIR` set, each seed writes
/// `BffSessionFamily/bff_session_second_look-<seed>.ndjson`.
#[tokio::test(start_paused = true)]
async fn bff_session_second_look_trace_matches_the_model() -> TestResult {
    for seed in 1..=2 {
        let run = TraceRun::new("bff_session_second_look", seed)?;
        let trace = SessionTrace::from_sink(SelectedTraceSink::from_env(run));
        let browser = Browser3::new(seed, trace.clone()).await?;
        let refresh = async |cookie: &str| refreshed_with(&browser.app, cookie).await;
        if seed == 2 {
            refresh(&browser.jar).await?;
            browser.clock.advance(SignedDuration::from_secs(30));
        }
        browser.store.failing_commits.store(2, Ordering::SeqCst);
        let uses_the_new_cookie = async {
            let rotated = refresh(&browser.jar).await?;
            let newer = cookie_pair(&rotated.set_cookie.ok_or("the first tab rotates")?)?;
            browser.clock.advance(SignedDuration::from_secs(1));
            refresh(&newer).await
        };
        let waits = async {
            tokio::time::sleep(Duration::from_millis(10)).await;
            refresh(&browser.jar).await
        };
        let (newest, waited) = tokio::join!(uses_the_new_cookie, waits);
        assert_eq!(waited?.status, StatusCode::SERVICE_UNAVAILABLE);
        let newest = cookie_pair(&newest?.set_cookie.ok_or("the new cookie rotates")?)?;
        assert_eq!(refresh(&newest).await?.status, StatusCode::OK);
        trace.finish().await?;
    }
    Ok(())
}

/// A browser whose family rotated once.
struct EndingBrowser {
    inner: Browser3,
    trace: SessionTrace,
    predecessor: String,
    head: String,
}

impl EndingBrowser {
    async fn start(seed: u64) -> Result<Self, TestError> {
        let sink = SelectedTraceSink::from_env(TraceRun::new("bff_session_end", seed)?);
        let trace = SessionTrace::from_sink(sink);
        let inner = Browser3::new(seed, trace.clone()).await?;
        let rotated = refreshed_with(&inner.app, &inner.jar).await?;
        let head = cookie_pair(&rotated.set_cookie.ok_or("the first refresh rotates")?)?;
        Ok(Self {
            predecessor: inner.jar.clone(),
            inner,
            trace,
            head,
        })
    }

    async fn logout(&self, cookie: &str) -> Result<StatusCode, TestError> {
        let response = send(&self.inner.app, request("logout", Some(cookie), None)?).await?;
        Ok(response.status())
    }

    /// `live` families remain, and the first family's head answers a refresh with `status`.
    async fn assert_families(&self, live: usize, status: StatusCode) -> TestResult {
        let rows = self.inner.store.snapshot().await;
        let families = rows
            .values()
            .filter(|row| row.revoked_at.is_none())
            .map(|row| row.family_id)
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(families.len(), live);
        let refreshed = refreshed_with(&self.inner.app, &self.head).await?;
        assert_eq!(refreshed.status, status);
        self.trace.finish().await?;
        Ok(())
    }
}

/// Signs in with the browser's `previous` cookie and returns the new one.
async fn sign_in(app: &Router, previous: Option<&str>) -> Result<String, TestError> {
    let response = send(app, request("exchange", previous, Some(&exchange_body()))?).await?;
    cookie_pair(&set_cookie(&response).ok_or("exchange set no cookie")?)
}

/// A second sign-in revokes the first family, and the purge then deletes that one and keeps the
/// family the browser uses. Writes `BffSessionFamily/bff_session_purge-1.ndjson`.
#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn bff_session_purge_trace_matches_the_model() -> TestResult {
    let migrations = super::super::ring_tests::migrations()?;
    let fixture = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = sqlx::PgPool::connect(fixture.connection_url()).await?;
    let sink = SelectedTraceSink::from_env(TraceRun::new("bff_session_purge", 1)?);
    let trace = SessionTrace::from_sink(sink);
    let clock = Arc::new(FakeClock::new());
    let state = BrowserSessionState::from_parts(
        local_config()?.with_insecure_local_cookie(true),
        &http_options(&[WEB_ORIGIN])?,
        Arc::new(super::super::ring_tests::postgres_store(&pool).await?),
        Arc::new(ReuseDetectingIdp::default()),
        Arc::clone(&clock),
        Arc::new(RecordingLimiter::default()),
    )?
    .with_trace(trace.clone())?;
    let app = router(state);
    let first = sign_in(&app, None).await?;
    let families = || async {
        sqlx::query_scalar::<_, Uuid>("SELECT DISTINCT family_id FROM baukit_auth_browser_sessions")
            .fetch_all(&pool)
            .await
    };
    let ended = *families().await?.first().ok_or("no family")?;
    let second = sign_in(&app, Some(&first)).await?;
    clock.advance(SignedDuration::from_secs(1));
    let limit = std::num::NonZeroU32::new(10).ok_or("a limit")?;
    super::super::purge_browser_sessions(&pool, clock.now(), limit).await?;
    let kept = families().await?;
    trace.purged(ended, !kept.contains(&ended)).await;
    trace.finish().await?;
    assert_eq!(kept.len(), 1);
    assert!(!kept.contains(&ended));
    assert_eq!(refreshed_with(&app, &second).await?.status, StatusCode::OK);
    Ok(())
}

async fn refreshed_with(app: &Router, cookie: &str) -> Result<Refreshed, TestError> {
    let response = send(app, request("refresh", Some(cookie), None)?).await?;
    Ok(Refreshed {
        status: response.status(),
        set_cookie: set_cookie(&response),
        retry_after: None,
        body: Value::Null,
    })
}

struct Random(u64);

impl Random {
    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % u64::try_from(bound).unwrap_or(1)).unwrap_or(0)
    }
}

/// The exchange logs the ErasureSaga `Login` into `baukit_trace_events`, and
/// a trace without a run logs nothing.
#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_exchange_logs_the_subjects_login_in_the_database() -> TestResult {
    let postgres = baukit_test::start_postgres().await?;
    let pool = sqlx::PgPool::connect(postgres.connection_url()).await?;
    sqlx::raw_sql("CREATE SEQUENCE baukit_trace_seq")
        .execute(&pool)
        .await?;
    let dir = std::env::temp_dir().join(format!("bff-login-{}", Uuid::new_v4()));
    let sink = SelectedTraceSink::from_dir(Some(dir.as_os_str()), TraceRun::new("auth", 0)?);
    let traced = SessionTrace::disabled().with_subject_login_sink(sink, pool.clone());
    Browser3::new(1, traced).await?;
    let silent = SelectedTraceSink::from_dir(None, TraceRun::new("auth", 1)?);
    let untraced = SessionTrace::disabled().with_subject_login_sink(silent, pool.clone());
    Browser3::new(2, untraced).await?;
    let lines = baukit_trace::database::database_trace_lines(&pool).await?;
    assert_eq!(lines.len(), 1, "{lines:?}");
    let line: Value = serde_json::from_str(lines.first().ok_or("no Login line")?)?;
    assert_eq!(line["model"], "ErasureSaga");
    assert_eq!(line["event"], "Login");
    assert_eq!(line["args"], serde_json::json!({ "subject": SUBJECT }));
    assert_eq!(line["state"], serde_json::json!({}));
    Ok(())
}
