//! The time between the rotation at the IdP and the commit of the new refresh token.
//!
//! The IdP here treats a refresh token like Keycloak with `revokeRefreshToken`: each one works
//! once, and an old one ends the session that it belongs to.

use std::collections::BTreeSet;

use tokio::{sync::Notify, time::sleep};
use tracing_subscriber::{Layer, layer::SubscriberExt as _, registry::LookupSpan};

use super::{
    super::{
        PendingRotations,
        connection_limits::MAX_LATE_STORES,
        erase_subject_browser_sessions, purge_browser_sessions,
        ring_tests::{migrations, postgres_store},
        store::PostgresSessionStore,
    },
    *,
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Hold {
    #[default]
    Never,
    /// The IdP has not rotated yet.
    Before,
    /// The IdP rotated, and its answer is on the way.
    After,
}

#[derive(Default)]
struct OneTimeIdp {
    /// The live token of each session, or `None` for an ended one.
    sessions: StdMutex<Vec<Option<u32>>>,
    revocations: StdMutex<BTreeSet<String>>,
    refreshes: AtomicUsize,
    /// Fails refreshes before they rotate anything.
    down: AtomicBool,
    /// Never answers a revocation.
    revocations_hang: AtomicBool,
    hold: StdMutex<Hold>,
    entered: Notify,
    released: Notify,
}

impl OneTimeIdp {
    fn tokens(session: usize, serial: u32) -> TokenSet {
        TokenSet {
            access_token: Zeroizing::new(format!("access-{session}-{serial}")),
            expires_in: ACCESS_LIFETIME,
            refresh_token: Some(Zeroizing::new(format!("{session}-{serial}"))),
            refresh_expires_in: None,
            id_token: Some(Zeroizing::new(format!("id:{SUBJECT}"))),
        }
    }

    fn rotate(&self, refresh_token: &str) -> Option<TokenSet> {
        let (session, serial) = refresh_token.split_once('-')?;
        let (session, serial) = (session.parse().ok()?, serial.parse().ok()?);
        let mut sessions = self.sessions.lock().ok()?;
        let live = sessions.get_mut(session)?;
        if *live != Some(serial) {
            *live = None;
            return None;
        }
        *live = Some(serial + 1);
        Some(Self::tokens(session, serial + 1))
    }

    fn hold(&self, hold: Hold) {
        if let Ok(mut held) = self.hold.lock() {
            *held = hold;
        }
    }

    async fn wait(&self, at: Hold) {
        let holds = self.hold.lock().is_ok_and(|hold| *hold == at);
        if holds {
            self.hold(Hold::Never);
            self.entered.notify_one();
            self.released.notified().await;
        }
    }

    fn is_live(&self, session: usize) -> bool {
        let sessions = self.sessions.lock();
        sessions.is_ok_and(|sessions| sessions.get(session).is_some_and(Option::is_some))
    }

    fn revoked(&self, refresh_token: &str) -> bool {
        let revocations = self.revocations.lock();
        revocations.is_ok_and(|revoked| revoked.contains(refresh_token))
    }
}

impl IdentityProvider for OneTimeIdp {
    async fn exchange(&self, _: &str, _: &str, _: &str) -> Result<TokenSet, IdpError> {
        let mut sessions = self
            .sessions
            .lock()
            .map_err(|_| IdpError::InvalidResponse("poisoned"))?;
        sessions.push(Some(0));
        Ok(Self::tokens(sessions.len() - 1, 0))
    }

    async fn refresh(&self, refresh_token: &str) -> Result<TokenSet, IdpError> {
        self.wait(Hold::Before).await;
        if self.down.load(Ordering::SeqCst) {
            return Err(IdpError::Unavailable(EgressError::Timeout));
        }
        self.refreshes.fetch_add(1, Ordering::SeqCst);
        let rotated = self.rotate(refresh_token);
        self.wait(Hold::After).await;
        rotated.ok_or(IdpError::InvalidGrant)
    }

    async fn revoke(&self, refresh_token: &str) -> Result<(), IdpError> {
        if let Ok(mut revocations) = self.revocations.lock() {
            revocations.insert(refresh_token.to_owned());
        }
        if self.revocations_hang.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        Ok(())
    }

    async fn subject(&self, _: &str) -> Result<String, IdpError> {
        Ok(SUBJECT.to_owned())
    }

    fn end_session_url(&self, _: Option<&str>) -> Option<String> {
        None
    }
}

struct Site<S> {
    app: Router,
    pending: PendingRotations,
    store: Arc<S>,
    idp: Arc<OneTimeIdp>,
    clock: Arc<FakeClock>,
    database: Option<sqlx::PgPool>,
    /// The clock of a database in memory that belongs to another instance.
    database_clock: Option<Arc<FakeClock>>,
}

impl Site<MemoryStore> {
    async fn in_memory() -> Result<Self, TestError> {
        let store = MemoryStore::new().await?;
        let clock = Arc::clone(&store.clock);
        Self::new(store, Arc::default(), clock)
    }

    /// Another instance on the same database, whose own clock is `ahead` seconds fast.
    fn peer(&self, ahead: i64) -> Result<Self, TestError> {
        let now = self.store.clock.now() + SignedDuration::from_secs(ahead);
        let clock = clock_at(now, false);
        Ok(Self {
            database_clock: Some(Arc::clone(&self.store.clock)),
            ..Self::new(self.store.peer()?, Arc::clone(&self.idp), clock)?
        })
    }

    fn fail_commits(&self, commits: usize) {
        self.store.failing_commits.store(commits, Ordering::SeqCst);
    }

    fn database_away(&self, away: bool) {
        self.store.away.store(away, Ordering::SeqCst);
    }
}

impl<S: SessionStore> Site<S> {
    fn new(store: S, idp: Arc<OneTimeIdp>, clock: Arc<FakeClock>) -> Result<Self, TestError> {
        let store = Arc::new(store);
        let state = BrowserSessionState::from_parts(
            local_config()?.with_insecure_local_cookie(true),
            &http_options(&[WEB_ORIGIN])?,
            Arc::clone(&store),
            Arc::clone(&idp),
            Arc::clone(&clock),
            Arc::new(RecordingLimiter::default()),
        )?;
        Ok(Self {
            pending: state.pending_rotations(),
            app: router(state),
            store,
            idp,
            clock,
            database: None,
            database_clock: None,
        })
    }

    async fn sign_in(&self, previous: Option<&str>) -> Result<String, TestError> {
        let request = request("exchange", previous, Some(&exchange_body()))?;
        let response = send(&self.app, request).await?;
        assert_eq!(response.status(), StatusCode::OK);
        cookie_pair(&set_cookie(&response).ok_or("the sign-in set no cookie")?)
    }

    /// The status and the cookie that the browser has afterwards.
    async fn refresh(&self, cookie: &str) -> Result<(StatusCode, String), TestError> {
        refresh_on(&self.app, cookie).await
    }

    fn start_refresh(&self, cookie: &str) -> Refreshing {
        let (app, cookie) = (self.app.clone(), cookie.to_owned());
        tokio::spawn(async move { refresh_on(&app, &cookie).await })
    }

    /// Rotates at the IdP and returns before the IdP's answer arrives.
    async fn start_rotation(&self, cookie: &str) -> Refreshing {
        self.idp.hold(Hold::After);
        let refreshing = self.start_refresh(cookie);
        self.idp.entered.notified().await;
        refreshing
    }

    async fn logout(&self, cookie: &str) -> TestResult {
        let response = send(&self.app, request("logout", Some(cookie), None)?).await?;
        assert!(response.status().is_success(), "{}", response.status());
        Ok(())
    }

    /// Lets time pass on the clock of the instance and on that of the database.
    async fn wait(&self, seconds: i64) -> TestResult {
        self.clock.advance(SignedDuration::from_secs(seconds));
        if let Some(clock) = &self.database_clock {
            clock.advance(SignedDuration::from_secs(seconds));
        }
        if let Some(pool) = &self.database {
            sqlx::query(
                "UPDATE baukit_auth_browser_sessions reservation
                     SET created_at = reservation.created_at - make_interval(secs => $1),
                         last_used_at = reservation.last_used_at - make_interval(secs => $1),
                         idle_expires_at = reservation.idle_expires_at - make_interval(secs => $1)
                     FROM baukit_auth_browser_sessions head
                     WHERE head.id = reservation.rotated_to AND head.refresh_token IS NOT NULL
                         AND head.idle_expires_at <> reservation.idle_expires_at",
            )
            .bind(f64::from(i32::try_from(seconds)?))
            .execute(pool)
            .await?;
        }
        Ok(())
    }
}

type Refreshing = tokio::task::JoinHandle<Result<(StatusCode, String), TestError>>;

async fn refresh_on(app: &Router, cookie: &str) -> Result<(StatusCode, String), TestError> {
    let response = send(app, request("refresh", Some(cookie), None)?).await?;
    let set_cookie = set_cookie(&response);
    let kept = match set_cookie {
        Some(set_cookie) => cookie_pair(&set_cookie)?,
        None => cookie.to_owned(),
    };
    if response.status() == StatusCode::SERVICE_UNAVAILABLE {
        assert_eq!(kept, cookie, "a browser that has to wait keeps its cookie");
    }
    Ok((response.status(), kept))
}

#[tokio::test(start_paused = true)]
async fn a_second_tab_does_not_end_the_session_while_a_failed_commit_is_retried() -> TestResult {
    let site = Site::in_memory().await?;
    let cookie = site.sign_in(None).await?;
    site.store.failing_commits.store(1, Ordering::SeqCst);

    let (first, second) = tokio::join!(site.refresh(&cookie), site.refresh(&cookie));

    let ((first, newest), (second, _)) = (first?, second?);
    assert_eq!((first, second), (StatusCode::OK, StatusCode::OK));
    assert!(site.idp.is_live(0));
    assert_eq!(site.idp.refreshes.load(Ordering::SeqCst), 1);
    assert_eq!(site.refresh(&newest).await?.0, StatusCode::OK);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_recovery_with_a_failed_commit_does_not_end_the_session() -> TestResult {
    let site = Site::in_memory().await?;
    let cookie = site.sign_in(None).await?;
    site.refresh(&cookie).await?;
    site.wait(30).await?;
    site.store.failing_commits.store(1, Ordering::SeqCst);

    let (first, second) = tokio::join!(site.refresh(&cookie), site.refresh(&cookie));

    let ((first, newest), (second, _)) = (first?, second?);
    assert_eq!((first, second), (StatusCode::OK, StatusCode::OK));
    assert!(site.idp.is_live(0));
    assert_eq!(site.refresh(&newest).await?.0, StatusCode::OK);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_commit_that_went_through_despite_its_error_is_not_repeated() -> TestResult {
    let site = Site::in_memory().await?;
    let cookie = site.sign_in(None).await?;
    site.store.lost_commits.store(1, Ordering::SeqCst);

    let (status, newest) = site.refresh(&cookie).await?;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(site.store.snapshot().await.len(), 2);
    assert_eq!(site.store.reservations().await, 0);
    assert_eq!(site.refresh(&newest).await?.0, StatusCode::OK);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_sign_in_that_cannot_read_the_previous_session_stores_nothing() -> TestResult {
    let site = Site::in_memory().await?;
    let cookie = site.sign_in(None).await?;
    site.store.failing_reads.store(1, Ordering::SeqCst);

    let again = request("exchange", Some(&cookie), Some(&exchange_body()))?;
    let refused = send(&site.app, again).await?;

    assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(set_cookie(&refused), None);
    assert_eq!(site.store.snapshot().await.len(), 1);
    let (status, _) = site.refresh(&cookie).await?;
    assert_eq!(status, StatusCode::OK, "the browser keeps its session");
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_rotated_token_outlives_a_database_outage() -> TestResult {
    for outage in [2, 60, 280] {
        let site = Site::in_memory().await?;
        let cookie = site.sign_in(None).await?;
        let refreshing = site.start_rotation(&cookie).await;
        site.database_away(true);
        site.idp.released.notify_one();
        assert_eq!(refreshing.await??.0, StatusCode::SERVICE_UNAVAILABLE);
        site.wait(outage).await?;
        sleep(Duration::from_secs(outage.unsigned_abs())).await;
        assert_eq!(
            site.refresh(&cookie).await?.0,
            StatusCode::SERVICE_UNAVAILABLE
        );

        site.database_away(false);
        sleep(Duration::from_secs(2)).await;

        let (status, newest) = site.refresh(&cookie).await?;
        assert_eq!(status, StatusCode::OK, "after {outage} s");
        assert_eq!(site.refresh(&newest).await?.0, StatusCode::OK);
        assert!(site.idp.is_live(0));
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_waiting_tab_does_not_take_over_a_rotation_that_is_still_retried() -> TestResult {
    let site = Site::in_memory().await?;
    let cookie = site.sign_in(None).await?;
    site.fail_commits(20);
    assert_eq!(
        site.refresh(&cookie).await?.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    for _ in 0..8 {
        assert_eq!(
            site.refresh(&cookie).await?.0,
            StatusCode::SERVICE_UNAVAILABLE
        );
        site.wait(5).await?;
        sleep(Duration::from_secs(1)).await;
    }
    sleep(Duration::from_secs(20)).await;

    assert_eq!(site.refresh(&cookie).await?.0, StatusCode::OK);
    assert!(site.idp.is_live(0));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn rotations_that_wait_for_the_database_leave_it_to_others() -> TestResult {
    let site = Site::in_memory().await?;
    let mut waiting = Vec::new();
    for _ in 0..2 * CONNECTIONS {
        let cookie = site.sign_in(None).await?;
        site.fail_commits(usize::MAX);
        assert_eq!(
            site.refresh(&cookie).await?.0,
            StatusCode::SERVICE_UNAVAILABLE
        );
        site.fail_commits(0);
        site.database_away(true);
        waiting.push(cookie);
        assert_eq!(
            site.store.connections.available_permits(),
            CONNECTIONS as usize
        );
        site.database_away(false);
    }
    let other = site.sign_in(None).await?;
    assert_eq!(site.refresh(&other).await?.0, StatusCode::OK);
    sleep(Duration::from_secs(3)).await;
    for cookie in waiting {
        assert_eq!(site.refresh(&cookie).await?.0, StatusCode::OK);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
enum Ending {
    Logout,
    SignIn,
    Erasure,
}

#[tokio::test(start_paused = true)]
async fn a_session_that_ends_during_the_retries_stays_ended() -> TestResult {
    for ending in [Ending::Logout, Ending::SignIn, Ending::Erasure] {
        let site = Site::in_memory().await?;
        let cookie = site.sign_in(None).await?;
        let refreshing = site.start_rotation(&cookie).await;
        site.fail_commits(4);
        site.idp.released.notify_one();
        assert_eq!(refreshing.await??.0, StatusCode::SERVICE_UNAVAILABLE);
        site.fail_commits(0);
        let left = match ending {
            Ending::Logout => {
                site.logout(&cookie).await?;
                0
            }
            Ending::SignIn => {
                site.sign_in(Some(&cookie)).await?;
                1
            }
            Ending::Erasure => {
                site.store.rows.lock().await.clear();
                0
            }
        };

        sleep(Duration::from_secs(3)).await;

        let rows = site.store.snapshot().await;
        let live = rows.values().filter(|row| row.revoked_at.is_none());
        assert_eq!(live.count(), left, "{ending:?}");
        let revoked = !matches!(ending, Ending::SignIn);
        assert_eq!(site.idp.revoked("0-1"), revoked, "{ending:?}");
        assert_eq!(site.refresh(&cookie).await?.0, StatusCode::UNAUTHORIZED);
    }
    Ok(())
}

/// Runs a refresh on a runtime of its own until the IdP holds it, and drops that runtime.
async fn dies_during_a_refresh<S: SessionStore>(
    site: &Site<S>,
    cookie: &str,
    hold: Hold,
) -> TestResult {
    let process = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    site.idp.hold(hold);
    let (app, cookie) = (site.app.clone(), cookie.to_owned());
    process.spawn(async move { refresh_on(&app, &cookie).await });
    site.idp.entered.notified().await;
    let ended = move || process.shutdown_timeout(Duration::from_secs(5));
    Ok(tokio::task::spawn_blocking(ended).await?)
}

/// Refreshes until the challenge of a silent owner lapses, with `pause` seconds between the looks.
/// However long the pauses are, the owner keeps the head for the same number of looks.
async fn look_until_it_lapses<S: SessionStore>(
    site: &Site<S>,
    cookie: &str,
    pause: i64,
) -> TestResult {
    const LOOKS: usize = 7;
    for look in 0..LOOKS {
        let (blocked, _) = site.refresh(cookie).await?;
        assert_eq!(blocked, StatusCode::SERVICE_UNAVAILABLE, "look {look}");
        site.wait(pause).await?;
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_process_that_dies_blocks_its_session_for_seconds_only() -> TestResult {
    let site = Site::in_memory().await?;
    for (session, (hold, pause, status)) in [
        (Hold::Before, 2, StatusCode::OK),
        (Hold::Before, 600, StatusCode::OK),
        (Hold::After, 2, StatusCode::UNAUTHORIZED),
    ]
    .into_iter()
    .enumerate()
    {
        let cookie = site.sign_in(None).await?;
        dies_during_a_refresh(&site, &cookie, hold).await?;
        look_until_it_lapses(&site, &cookie, pause).await?;
        assert_eq!(site.refresh(&cookie).await?.0, status);
        assert_eq!(site.idp.is_live(session), status == StatusCode::OK);
    }
    Ok(())
}

/// Lets a rotation wait for the database, with the answer that the browser gets by then.
async fn unstored(site: &Site<MemoryStore>, cookie: &str) -> TestResult {
    site.fail_commits(3);
    let (status, _) = site.refresh(cookie).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_new_token_is_revoked_unless_the_user_signed_in_again() -> TestResult {
    for signs_in_again in [false, true] {
        for reused in [false, true] {
            let site = Site::in_memory().await?;
            let first = site.sign_in(None).await?;
            let (_, second) = site.refresh(&first).await?;
            let (_, third) = site.refresh(&second).await?;
            unstored(&site, &third).await?;
            if reused {
                assert_eq!(site.refresh(&first).await?.0, StatusCode::UNAUTHORIZED);
            } else {
                site.logout(&third).await?;
            }
            site.wait(1).await?;
            if signs_in_again {
                site.sign_in(None).await?;
            }

            sleep(Duration::from_secs(3)).await;

            let case = format!("reused: {reused}, signs in again: {signs_in_again}");
            assert_eq!(site.idp.revoked("0-3"), !signs_in_again, "{case}");
        }
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn an_earlier_sign_in_elsewhere_does_not_keep_the_new_token_alive() -> TestResult {
    let site = Site::in_memory().await?;
    site.sign_in(None).await?;
    site.wait(60).await?;
    let cookie = site.sign_in(None).await?;
    unstored(&site, &cookie).await?;
    site.logout(&cookie).await?;

    sleep(Duration::from_secs(3)).await;

    assert!(site.idp.revoked("1-1"));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_commit_that_hangs_does_not_end_the_session() -> TestResult {
    let site = Site::in_memory().await?;
    let cookie = site.sign_in(None).await?;
    site.store.hanging_commits.store(1, Ordering::SeqCst);
    let asked = tokio::time::Instant::now();
    let first = site.start_refresh(&cookie);
    let (second, _) = site.refresh(&cookie).await?;
    assert_eq!(second, StatusCode::SERVICE_UNAVAILABLE);
    let (status, _) = first.await??;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(asked.elapsed().as_millis(), 7_500);
    while asked.elapsed() < Duration::from_secs(30) {
        assert_eq!(
            site.refresh(&cookie).await?.0,
            StatusCode::SERVICE_UNAVAILABLE
        );
        site.wait(2).await?;
    }
    sleep(Duration::from_secs(2)).await;

    let (status, newest) = site.refresh(&cookie).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(site.idp.is_live(0));
    assert_eq!(site.refresh(&newest).await?.0, StatusCode::OK);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn an_instance_with_a_fast_clock_waits_as_long_as_the_others() -> TestResult {
    let site = Site::in_memory().await?;
    let ahead = site.peer(15)?;
    let cookie = site.sign_in(None).await?;
    site.fail_commits(20);
    let (status, _) = site.refresh(&cookie).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    for _ in 0..2 {
        let (status, _) = ahead.refresh(&cookie).await?;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    }
    site.fail_commits(0);
    sleep(Duration::from_secs(2)).await;

    assert_eq!(ahead.refresh(&cookie).await?.0, StatusCode::OK);
    assert!(site.idp.is_live(0));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_refresh_after_an_idp_outage_does_not_wait() -> TestResult {
    let site = Site::in_memory().await?;
    let cookie = site.sign_in(None).await?;
    site.idp.down.store(true, Ordering::SeqCst);
    let (status, _) = site.refresh(&cookie).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    site.idp.down.store(false, Ordering::SeqCst);
    assert_eq!(site.refresh(&cookie).await?.0, StatusCode::OK);
    Ok(())
}

/// The first request sleeps between its reservation and its IdP call until another one has taken
/// the reservation over.
#[tokio::test(start_paused = true)]
async fn an_owner_that_was_replaced_before_the_idp_call_sends_nothing() -> TestResult {
    let site = Site::in_memory().await?;
    let cookie = site.sign_in(None).await?;
    let before = site.store.rows.lock().await;
    let refreshing = site.start_refresh(&cookie);
    sleep(Duration::from_millis(1)).await;
    let between = tokio::spawn(Arc::clone(&site.store.rows).lock_owned());
    sleep(Duration::from_millis(1)).await;
    drop(before);
    let mut rows = between.await?;
    let reservation = rows.values_mut().find(|row| row.rotated_to.is_some());
    reservation.ok_or("the request reserved")?.secret_hash = vec![7; 32];
    drop(rows);

    assert_eq!(refreshing.await??.0, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(site.idp.refreshes.load(Ordering::SeqCst), 0);
    assert_eq!(site.store.reservations().await, 1);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_rotated_token_waits_no_longer_than_its_cookie_can_fetch_it() -> TestResult {
    let site = Site::in_memory().await?;
    let cookie = site.sign_in(None).await?;
    unstored(&site, &cookie).await?;
    site.database_away(true);
    sleep(Duration::from_secs(5 * 60 + 5)).await;
    site.database_away(false);
    sleep(Duration::from_secs(5)).await;

    assert_eq!(site.store.snapshot().await.len(), 1);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_lost_commit_answer_does_not_bring_an_ended_session_back() -> TestResult {
    let site = Site::in_memory().await?;
    let cookie = site.sign_in(None).await?;
    site.store.lost_commits.store(1, Ordering::SeqCst);
    let refreshing = site.start_refresh(&cookie);
    while site.store.snapshot().await.len() < 2 {
        sleep(Duration::from_millis(1)).await;
    }
    site.sign_in(Some(&cookie)).await?;

    let (status, kept) = refreshing.await??;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(kept, cookie, "the answer sets no cookie");
    assert!(!site.idp.revoked("0-1"));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn only_so_many_rotated_tokens_wait_for_the_database() -> TestResult {
    let site = Site::in_memory().await?;
    let mut cookies = Vec::new();
    for _ in 0..=MAX_LATE_STORES {
        cookies.push(site.sign_in(None).await?);
    }
    site.fail_commits(usize::MAX);
    for cookie in &cookies {
        let (status, _) = site.refresh(cookie).await?;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    }
    site.fail_commits(0);
    sleep(Duration::from_secs(5)).await;

    let stored = site.store.snapshot().await.len() - cookies.len();
    assert_eq!(stored, MAX_LATE_STORES as usize);
    Ok(())
}

/// The names of the spans that ended.
#[derive(Clone, Default)]
struct EndedSpans(Arc<StdMutex<Vec<&'static str>>>);

impl EndedSpans {
    fn contains(&self, name: &str) -> bool {
        self.0.lock().is_ok_and(|ended| ended.contains(&name))
    }
}

impl<S: tracing::Subscriber + for<'span> LookupSpan<'span>> Layer<S> for EndedSpans {
    fn on_close(&self, id: tracing::Id, context: tracing_subscriber::layer::Context<'_, S>) {
        if let (Some(span), Ok(mut ended)) = (context.span(&id), self.0.lock()) {
            ended.push(span.name());
        }
    }
}

#[tokio::test(start_paused = true)]
async fn the_span_of_the_request_ends_before_a_late_store() -> TestResult {
    use tracing::Instrument as _;

    let ended = EndedSpans::default();
    let subscriber = tracing_subscriber::registry().with(ended.clone());
    let _default = baukit_test::capture_default(subscriber);
    let site = Site::in_memory().await?;
    let cookie = site.sign_in(None).await?;
    site.fail_commits(5);
    let request = tracing::info_span!("request");
    let (status, _) = site.refresh(&cookie).instrument(request).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    sleep(Duration::from_millis(100)).await;
    assert!(ended.contains("request"));
    assert!(!ended.contains("store_rotated_refresh_token"));

    sleep(Duration::from_secs(4)).await;
    assert!(ended.contains("store_rotated_refresh_token"));
    assert_eq!(site.refresh(&cookie).await?.0, StatusCode::OK);
    Ok(())
}

/// Lets the next `failures` commits of a session with tokens fail in the database.
async fn fail_postgres_commits(pool: &sqlx::PgPool, failures: i64) -> TestResult {
    sqlx::raw_sql(
        "CREATE SEQUENCE IF NOT EXISTS failed_commits MINVALUE -100;
         CREATE OR REPLACE FUNCTION fail_commit() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
             IF nextval('failed_commits') <= 0 THEN
                 RAISE EXCEPTION 'the commit fails';
             END IF;
             RETURN NULL;
         END $$;
         DROP TRIGGER IF EXISTS fail_commit ON baukit_auth_browser_sessions;
         CREATE CONSTRAINT TRIGGER fail_commit AFTER INSERT ON baukit_auth_browser_sessions
             DEFERRABLE INITIALLY DEFERRED FOR EACH ROW
             WHEN (NEW.refresh_token IS NOT NULL) EXECUTE FUNCTION fail_commit();",
    )
    .execute(pool)
    .await?;
    sqlx::query("SELECT setval('failed_commits', $1)")
        .bind(-failures)
        .execute(pool)
        .await?;
    Ok(())
}

fn clock_at(now: Timestamp, ticks: bool) -> Arc<FakeClock> {
    let clock = FakeClock {
        ticks,
        ..FakeClock::new()
    };
    clock.advance(now.duration_since(clock.now()));
    Arc::new(clock)
}

async fn on_postgres(pool: &sqlx::PgPool) -> Result<Site<PostgresSessionStore>, TestError> {
    let clock = clock_at(Timestamp::now(), true);
    let site = Site::new(postgres_store(pool).await?, Arc::default(), clock)?;
    Ok(Site {
        database: Some(pool.clone()),
        ..site
    })
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn tabs_that_race_a_failed_commit_on_postgres_keep_the_session() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = sqlx::PgPool::connect(postgres.connection_url()).await?;
    let site = on_postgres(&pool).await?;
    let cookie = site.sign_in(None).await?;
    fail_postgres_commits(&pool, 2).await?;

    let (first, second, third) = tokio::join!(
        site.refresh(&cookie),
        site.refresh(&cookie),
        site.refresh(&cookie)
    );

    let answers = [first?, second?, third?];
    assert!(answers.iter().all(|(status, _)| *status == StatusCode::OK));
    assert_eq!(site.idp.refreshes.load(Ordering::SeqCst), 1);
    let newest = answers.iter().find(|(_, kept)| *kept != cookie);
    let (_, newest) = newest.ok_or("one tab got the new cookie")?;
    assert_eq!(site.refresh(newest).await?.0, StatusCode::OK);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM baukit_auth_browser_sessions")
        .fetch_one(&pool)
        .await?;
    assert_eq!(rows, 3, "no reservation is left");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_process_that_dies_blocks_its_session_on_postgres_for_seconds_only() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = sqlx::PgPool::connect(postgres.connection_url()).await?;
    let site = on_postgres(&pool).await?;
    let cookie = site.sign_in(None).await?;
    dies_during_a_refresh(&site, &cookie, Hold::Before).await?;
    look_until_it_lapses(&site, &cookie, 2).await?;
    assert_eq!(site.refresh(&cookie).await?.0, StatusCode::OK);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erasure_or_purge_takes_the_reservation_along() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = sqlx::PgPool::connect(postgres.connection_url()).await?;
    let site = on_postgres(&pool).await?;
    let limit = std::num::NonZeroU32::new(10).ok_or("a limit")?;
    for erased in [true, false] {
        let cookie = site.sign_in(None).await?;
        fail_postgres_commits(&pool, 3).await?;
        assert_eq!(
            site.refresh(&cookie).await?.0,
            StatusCode::SERVICE_UNAVAILABLE
        );
        let removed = if erased {
            erase_subject_browser_sessions(&pool, SUBJECT).await?
        } else {
            let after_expiry = site.clock.now() + SignedDuration::from_hours(24 * 365);
            purge_browser_sessions(&pool, after_expiry, limit).await?;
            2
        };
        assert_eq!(removed, 2, "the head and its reservation");
        let token = if erased { "0-1" } else { "1-1" };
        late_store::eventually("the late store gives the token up", || async {
            Ok(site.idp.revoked(token))
        })
        .await?;
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM baukit_auth_browser_sessions")
            .fetch_one(&pool)
            .await?;
        assert_eq!(rows, 0, "erased: {erased}");
    }
    Ok(())
}

/// Calls the function `at_commit` of a test when a commit of a session with tokens ends.
const AT_COMMIT: &str = "CREATE SEQUENCE commits;
    CREATE CONSTRAINT TRIGGER at_commit AFTER INSERT ON baukit_auth_browser_sessions
        DEFERRABLE INITIALLY DEFERRED FOR EACH ROW
        WHEN (NEW.refresh_token IS NOT NULL) EXECUTE FUNCTION at_commit();";

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_commit_that_lands_after_its_timeout_counts_once() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(postgres.connection_url())
        .await?;
    let site = on_postgres(&pool).await?;
    let cookie = site.sign_in(None).await?;
    sqlx::raw_sql(
        "CREATE FUNCTION at_commit() RETURNS trigger LANGUAGE plpgsql SET lock_timeout = 0 AS $$
         BEGIN
             IF nextval('commits') = 1 THEN PERFORM pg_advisory_xact_lock_shared(4711); END IF;
             RETURN NULL;
         END $$;",
    )
    .execute(&pool)
    .await?;
    sqlx::raw_sql(AT_COMMIT).execute(&pool).await?;
    let gate = late_store::closed_gate(postgres.connection_url()).await?;

    let (status, _) = site.refresh(&cookie).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let waiting = super::erasure::waiting_in(&pool).await?;
    assert_eq!(waiting, 1, "the first commit has not ended");
    drop(gate);
    late_store::eventually("the commit lands", || async {
        Ok(late_store::successors(&pool).await? == 1)
    })
    .await?;

    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM baukit_auth_browser_sessions")
        .fetch_one(&pool)
        .await?;
    assert_eq!(rows, 2, "the session has one successor and no reservation");
    let connections = tokio::try_join!(pool.begin(), pool.begin())?;
    for mut connection in [connections.0, connections.1] {
        let locks: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks WHERE pid = pg_backend_pid() AND locktype = 'advisory'",
        )
        .fetch_one(&mut *connection)
        .await?;
        assert_eq!(locks, 0, "a connection comes back without its transaction");
    }
    assert_eq!(site.refresh(&cookie).await?.0, StatusCode::OK);
    assert_eq!(site.idp.refreshes.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_error_that_stays_is_not_retried() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = sqlx::PgPool::connect(postgres.connection_url()).await?;
    let site = on_postgres(&pool).await?;
    let cookie = site.sign_in(None).await?;
    sqlx::raw_sql(
        "CREATE FUNCTION at_commit() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
             IF nextval('commits') = 1 THEN RAISE EXCEPTION USING ERRCODE = 'check_violation'; END IF;
             RETURN NULL;
         END $$;",
    )
    .execute(&pool)
    .await?;
    sqlx::raw_sql(AT_COMMIT).execute(&pool).await?;

    let (status, _) = site.refresh(&cookie).await?;

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    sleep(Duration::from_secs(3)).await;
    let commits: i64 = sqlx::query_scalar("SELECT last_value FROM commits")
        .fetch_one(&pool)
        .await?;
    assert_eq!(commits, 1);
    Ok(())
}

#[path = "answer_tests.rs"]
mod answers;

#[path = "late_store_tests.rs"]
mod late_store;

#[path = "held_up_tests.rs"]
mod held_up;
