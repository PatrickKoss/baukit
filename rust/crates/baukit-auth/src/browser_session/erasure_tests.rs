use sqlx::PgPool;
use tokio::task::JoinHandle;

use super::{
    super::{
        erase_subject_browser_sessions, purge_browser_sessions,
        ring_tests::{migrations, postgres_store},
    },
    *,
};

/// Free text as an IdP may send it.
const QUOTED_SUBJECT: &str = "o'brien\\'; DELETE FROM baukit_auth_browser_sessions; -- $1 ünï";
const OTHER_SUBJECT: &str = "someone-else";
const WAIT_LIMIT: Duration = Duration::from_secs(20);

/// An IdP that signs in the subject named by the code, and holds refreshes while `held` is set.
#[derive(Default)]
struct HeldIdp {
    serial: AtomicUsize,
    held: AtomicBool,
    refuses: AtomicBool,
    entered: AtomicUsize,
    released: tokio::sync::Notify,
}

impl HeldIdp {
    fn tokens(&self, id_token: Option<String>) -> TokenSet {
        let serial = self.serial.fetch_add(1, Ordering::SeqCst);
        TokenSet {
            access_token: Zeroizing::new(format!("access-{serial}")),
            expires_in: ACCESS_LIFETIME,
            refresh_token: Some(Zeroizing::new(format!("refresh-{serial}"))),
            refresh_expires_in: None,
            id_token: id_token.map(Zeroizing::new),
        }
    }

    fn hold(&self) {
        self.entered.store(0, Ordering::SeqCst);
        self.held.store(true, Ordering::SeqCst);
    }

    fn release(&self) {
        self.held.store(false, Ordering::SeqCst);
        self.released.notify_waiters();
    }

    async fn holds(&self, refreshes: usize) -> TestResult {
        tokio::time::timeout(WAIT_LIMIT, async {
            while self.entered.load(Ordering::SeqCst) < refreshes {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
        Ok(())
    }
}

impl IdentityProvider for HeldIdp {
    async fn exchange(&self, code: &str, _: &str, _: &str) -> Result<TokenSet, IdpError> {
        Ok(self.tokens(Some(code.to_owned())))
    }

    async fn refresh(&self, _: &str) -> Result<TokenSet, IdpError> {
        let released = self.released.notified();
        if self.held.load(Ordering::SeqCst) {
            self.entered.fetch_add(1, Ordering::SeqCst);
            released.await;
        }
        if self.refuses.load(Ordering::SeqCst) {
            return Err(IdpError::InvalidGrant);
        }
        Ok(self.tokens(None))
    }

    async fn revoke(&self, _: &str) -> Result<(), IdpError> {
        Ok(())
    }

    async fn subject(&self, id_token: &str) -> Result<String, IdpError> {
        Ok(id_token.to_owned())
    }

    fn end_session_url(&self, _: Option<&str>) -> Option<String> {
        None
    }
}

type Answer = (StatusCode, Option<String>);

#[derive(Clone)]
struct Sessions {
    app: Router,
    idp: Arc<HeldIdp>,
    pool: PgPool,
}

impl Sessions {
    async fn on(database_url: &str) -> Result<Self, TestError> {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(20)
            .connect(database_url)
            .await?;
        let idp = Arc::new(HeldIdp::default());
        let app = router(BrowserSessionState::from_parts(
            local_config()?.with_insecure_local_cookie(true),
            &http_options(&[WEB_ORIGIN])?,
            Arc::new(postgres_store(&pool).await?),
            Arc::clone(&idp),
            Arc::new(FakeClock::new()),
            Arc::new(RecordingLimiter::default()),
        )?);
        Ok(Self { app, idp, pool })
    }

    async fn call(
        &self,
        path: &str,
        cookie: Option<&str>,
        body: Option<&Value>,
    ) -> Result<Answer, TestError> {
        let response = send(&self.app, request(path, cookie, body)?).await?;
        let cookie = set_cookie(&response).as_deref().map(cookie_pair);
        Ok((response.status(), cookie.transpose()?))
    }

    async fn login(&self, subject: &str, previous: Option<&str>) -> Result<Answer, TestError> {
        let mut body = exchange_body();
        body["code"] = subject.into();
        self.call("exchange", previous, Some(&body)).await
    }

    async fn sign_in(&self, subject: &str) -> Result<String, TestError> {
        let (status, cookie) = self.login(subject, None).await?;
        assert_eq!(status, StatusCode::OK);
        cookie.ok_or_else(|| "the login set no cookie".into())
    }

    async fn refresh(&self, cookie: &str) -> Result<Answer, TestError> {
        self.call("refresh", Some(cookie), None).await
    }

    fn start_refresh(&self, cookie: &str) -> JoinHandle<Result<Answer, TestError>> {
        let (sessions, cookie) = (self.clone(), cookie.to_owned());
        tokio::spawn(async move { sessions.refresh(&cookie).await })
    }

    fn start_erasure(&self, subject: &'static str, by: Eraser) -> JoinHandle<sqlx::Result<u64>> {
        let pool = self.pool.clone();
        tokio::spawn(async move {
            match by {
                Eraser::Pool => erase_subject_browser_sessions(&pool, subject).await,
                Eraser::Transaction => {
                    let mut transaction = pool.begin().await?;
                    let erased = erase_subject_browser_sessions(&mut *transaction, subject).await?;
                    transaction.commit().await?;
                    Ok(erased)
                }
            }
        })
    }

    async fn rows_of(&self, subject: &str) -> Result<i64, TestError> {
        Ok(sqlx::query_scalar(
            "SELECT count(*) FROM baukit_auth_browser_sessions WHERE subject = $1",
        )
        .bind(subject)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Returns once `waiters` database sessions wait for a lock.
    async fn lock_waiters(&self, waiters: i64) -> TestResult {
        tokio::time::timeout(WAIT_LIMIT, async {
            loop {
                let waiting: i64 = sqlx::query_scalar(
                    "SELECT count(DISTINCT pid) FROM pg_locks WHERE NOT granted",
                )
                .fetch_one(&self.pool)
                .await?;
                if waiting >= waiters {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?
    }
}

#[derive(Clone, Copy, Debug)]
enum Eraser {
    Pool,
    Transaction,
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erasure_during_a_refresh_leaves_no_session_of_the_subject() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::on(postgres.connection_url()).await?;
    let other = sessions.sign_in(OTHER_SUBJECT).await?;
    for eraser in [Eraser::Pool, Eraser::Transaction] {
        let cookie = sessions.sign_in(QUOTED_SUBJECT).await?;
        sessions.idp.hold();
        let refresh = sessions.start_refresh(&cookie);
        sessions.idp.holds(1).await?;
        let erasure = sessions.start_erasure(QUOTED_SUBJECT, eraser);
        sessions.lock_waiters(1).await?;
        sessions.idp.release();

        let (status, successor) = refresh.await??;
        let erased = erasure.await??;

        assert_eq!(status, StatusCode::OK, "{eraser:?}");
        assert_eq!(sessions.rows_of(QUOTED_SUBJECT).await?, 0, "{eraser:?}");
        assert_eq!(erased, 2, "{eraser:?}");
        let successor = successor.ok_or("the refresh rotates")?;
        for ended in [&cookie, &successor] {
            assert_eq!(sessions.refresh(ended).await?.0, StatusCode::UNAUTHORIZED);
        }
    }
    assert_eq!(sessions.rows_of(OTHER_SUBJECT).await?, 1);
    assert_eq!(sessions.refresh(&other).await?.0, StatusCode::OK);
    let again = sessions.sign_in(QUOTED_SUBJECT).await?;
    assert_eq!(sessions.refresh(&again).await?.0, StatusCode::OK);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn requests_that_queue_behind_an_erasure_find_their_session_gone() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::on(postgres.connection_url()).await?;
    let laptop = sessions.sign_in(QUOTED_SUBJECT).await?;
    let phone = sessions.sign_in(QUOTED_SUBJECT).await?;
    let tablet = sessions.sign_in(QUOTED_SUBJECT).await?;
    sessions.idp.hold();
    let running = [&laptop, &phone].map(|cookie| sessions.start_refresh(cookie));
    sessions.idp.holds(2).await?;
    let erasure = sessions.start_erasure(QUOTED_SUBJECT, Eraser::Transaction);
    sessions.lock_waiters(1).await?;
    let same_cookie = sessions.start_refresh(&laptop);
    let same_subject = sessions.start_refresh(&tablet);
    sessions.lock_waiters(3).await?;
    sessions.idp.release();

    for refresh in running {
        assert_eq!(refresh.await??.0, StatusCode::OK);
    }
    assert_eq!(erasure.await??, 5);
    for late in [same_cookie, same_subject] {
        assert_eq!(late.await??.0, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(sessions.rows_of(QUOTED_SUBJECT).await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erasure_removes_a_login_that_is_being_stored() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::on(postgres.connection_url()).await?;
    let mut data_keys = sessions.pool.begin().await?;
    sqlx::query("SELECT 1 FROM baukit_data_keys FOR UPDATE")
        .execute(&mut *data_keys)
        .await?;
    let storing = sessions.clone();
    let login = tokio::spawn(async move { storing.login(QUOTED_SUBJECT, None).await });
    sessions.lock_waiters(1).await?;
    let erasure = sessions.start_erasure(QUOTED_SUBJECT, Eraser::Pool);
    let queued = sessions.lock_waiters(2).await;
    data_keys.rollback().await?;

    assert_eq!(login.await??.0, StatusCode::OK);
    assert_eq!(erasure.await??, 1, "queued: {queued:?}");
    assert_eq!(sessions.rows_of(QUOTED_SUBJECT).await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_replayed_cookie_and_a_refused_refresh_of_its_successor_do_not_deadlock() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::on(postgres.connection_url()).await?;
    let first = sessions.sign_in(QUOTED_SUBJECT).await?;
    let (_, second) = sessions.refresh(&first).await?;
    let second = second.ok_or("the refresh rotates")?;
    sessions.idp.hold();
    let refused = sessions.start_refresh(&second);
    sessions.idp.holds(1).await?;
    let replay = sessions.start_refresh(&first);
    sessions.lock_waiters(1).await?;
    sessions.idp.refuses.store(true, Ordering::SeqCst);
    sessions.idp.release();

    let answers = (refused.await??.0, replay.await??.0);
    assert_eq!(
        answers,
        (StatusCode::UNAUTHORIZED, StatusCode::UNAUTHORIZED)
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn concurrent_session_requests_and_erasures_never_deadlock() -> TestResult {
    const ROUNDS: usize = 40;
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::on(postgres.connection_url()).await?;
    for round in 0..ROUNDS {
        let mine = sessions.sign_in(QUOTED_SUBJECT).await?;
        let (_, newer) = sessions.refresh(&mine).await?;
        let newer = newer.ok_or("the refresh rotates")?;
        let theirs = sessions.sign_in(OTHER_SUBJECT).await?;
        sessions.idp.refuses.store(round % 2 == 1, Ordering::SeqCst);
        let (replay, refresh, logout, to_other, to_mine, erasure, other_erasure) = tokio::join!(
            sessions.refresh(&mine),
            sessions.refresh(&newer),
            sessions.call("logout", Some(&mine), None),
            sessions.login(OTHER_SUBJECT, Some(&newer)),
            sessions.login(QUOTED_SUBJECT, Some(&theirs)),
            sessions.start_erasure(QUOTED_SUBJECT, Eraser::Transaction),
            sessions.start_erasure(OTHER_SUBJECT, Eraser::Pool),
        );
        for answer in [replay, refresh, logout, to_other, to_mine] {
            let status = answer?.0;
            assert!(!status.is_server_error(), "round {round}: {status}");
        }
        erasure??;
        other_erasure??;
    }
    for subject in [QUOTED_SUBJECT, OTHER_SUBJECT] {
        sessions.start_erasure(subject, Eraser::Pool).await??;
        assert_eq!(sessions.rows_of(subject).await?, 0);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_purge_leaves_a_family_with_a_locked_row_to_the_next_run() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::on(postgres.connection_url()).await?;
    for subject in [QUOTED_SUBJECT, OTHER_SUBJECT] {
        let first = sessions.sign_in(subject).await?;
        let (_, second) = sessions.refresh(&first).await?;
        let second = second.ok_or("the refresh rotates")?;
        sessions.idp.refuses.store(true, Ordering::SeqCst);
        let refused = sessions.refresh(&second).await?;
        assert_eq!(refused.0, StatusCode::UNAUTHORIZED);
        sessions.idp.refuses.store(false, Ordering::SeqCst);
    }
    let purge = async || -> Result<u64, TestError> {
        let after_the_end = FakeClock::new().now() + SignedDuration::from_secs(1);
        let families = std::num::NonZeroU32::new(10).ok_or("no families")?;
        let purge = purge_browser_sessions(&sessions.pool, after_the_end, families);
        Ok(tokio::time::timeout(WAIT_LIMIT, purge).await??)
    };
    let mut request = sessions.pool.begin().await?;
    sqlx::query(
        "SELECT 1 FROM baukit_auth_browser_sessions
         WHERE subject = $1 AND rotated_to IS NOT NULL FOR UPDATE",
    )
    .bind(QUOTED_SUBJECT)
    .execute(&mut *request)
    .await?;

    assert_eq!(purge().await?, 2);
    assert_eq!(sessions.rows_of(QUOTED_SUBJECT).await?, 2);
    request.rollback().await?;
    assert_eq!(purge().await?, 2);
    Ok(())
}
