//! The time between the rotation at the IdP and the commit of the new refresh token.
//!
//! The IdP here treats a refresh token like Keycloak with `revokeRefreshToken`: each one works
//! once, and an old one ends the session that it belongs to.

use std::collections::BTreeSet;

use tokio::sync::Notify;

use super::{
    super::{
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
        self.refreshes.fetch_add(1, Ordering::SeqCst);
        let rotated = self.rotate(refresh_token);
        self.wait(Hold::After).await;
        rotated.ok_or(IdpError::InvalidGrant)
    }

    async fn revoke(&self, refresh_token: &str) -> Result<(), IdpError> {
        if let Ok(mut revocations) = self.revocations.lock() {
            revocations.insert(refresh_token.to_owned());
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
    store: Arc<S>,
    idp: Arc<OneTimeIdp>,
    clock: Arc<FakeClock>,
}

impl Site<MemoryStore> {
    async fn in_memory() -> Result<Self, TestError> {
        Self::on(MemoryStore::new().await?)
    }

    fn fail_commits(&self, commits: usize) {
        self.store.failing_commits.store(commits, Ordering::SeqCst);
    }

    fn database_away(&self, away: bool) {
        self.store.away.store(away, Ordering::SeqCst);
    }
}

impl<S: SessionStore> Site<S> {
    fn on(store: S) -> Result<Self, TestError> {
        let (store, idp) = (Arc::new(store), Arc::new(OneTimeIdp::default()));
        let clock = Arc::new(FakeClock::new());
        let app = router(BrowserSessionState::from_parts(
            local_config()?.with_insecure_local_cookie(true),
            &http_options(&[WEB_ORIGIN])?,
            Arc::clone(&store),
            Arc::clone(&idp),
            Arc::clone(&clock),
            Arc::new(RecordingLimiter::default()),
        )?);
        Ok(Self {
            app,
            store,
            idp,
            clock,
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

    fn wait(&self, seconds: i64) {
        self.clock.advance(SignedDuration::from_secs(seconds));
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
    site.wait(30);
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
async fn a_rotated_token_outlives_a_database_outage() -> TestResult {
    for outage in [2, 60, 280] {
        let site = Site::in_memory().await?;
        let cookie = site.sign_in(None).await?;
        let refreshing = site.start_rotation(&cookie).await;
        site.database_away(true);
        site.idp.released.notify_one();
        assert_eq!(refreshing.await??.0, StatusCode::SERVICE_UNAVAILABLE);
        site.wait(outage);
        tokio::time::sleep(Duration::from_secs(outage.unsigned_abs())).await;
        assert_eq!(
            site.refresh(&cookie).await?.0,
            StatusCode::SERVICE_UNAVAILABLE
        );

        site.database_away(false);
        tokio::time::sleep(Duration::from_secs(2)).await;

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
        site.wait(5);
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    tokio::time::sleep(Duration::from_secs(20)).await;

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
    tokio::time::sleep(Duration::from_secs(3)).await;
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

        tokio::time::sleep(Duration::from_secs(3)).await;

        let rows = site.store.snapshot().await;
        let live = rows.values().filter(|row| row.revoked_at.is_none());
        assert_eq!(live.count(), left, "{ending:?}");
        assert!(site.idp.revoked("0-1"), "{ending:?}");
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
    process.shutdown_background();
    Ok(())
}

async fn assert_a_dead_process_blocks_for_seconds<S: SessionStore>(site: Site<S>) -> TestResult {
    for (session, hold, status) in [
        (0, Hold::Before, StatusCode::OK),
        (1, Hold::After, StatusCode::UNAUTHORIZED),
    ] {
        let cookie = site.sign_in(None).await?;
        dies_during_a_refresh(&site, &cookie, hold).await?;
        for wait in [0, 9, 2] {
            site.wait(wait);
            if wait != 2 {
                let (blocked, _) = site.refresh(&cookie).await?;
                assert_eq!(blocked, StatusCode::SERVICE_UNAVAILABLE);
            }
        }
        assert_eq!(site.refresh(&cookie).await?.0, status);
        assert_eq!(site.idp.is_live(session), status == StatusCode::OK);
    }
    Ok(())
}

#[tokio::test]
async fn a_process_that_dies_blocks_its_session_for_seconds_only() -> TestResult {
    assert_a_dead_process_blocks_for_seconds(Site::in_memory().await?).await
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

async fn on_postgres(pool: &sqlx::PgPool) -> Result<Site<PostgresSessionStore>, TestError> {
    Site::on(postgres_store(pool).await?)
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
    assert_a_dead_process_blocks_for_seconds(on_postgres(&pool).await?).await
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
        tokio::time::sleep(Duration::from_secs(3)).await;
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM baukit_auth_browser_sessions")
            .fetch_one(&pool)
            .await?;
        assert_eq!(rows, 0, "erased: {erased}");
        assert!(site.idp.revoked(if erased { "0-1" } else { "1-1" }));
    }
    Ok(())
}
