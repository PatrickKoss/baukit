use tokio::task::JoinSet;

use super::*;

const STRANGER: &str = "stranger";
const WAITING_REQUESTS: usize = 12;
/// Longer than a request waits for its turn.
const PAST_QUEUE: Duration = Duration::from_millis(1_500);

#[derive(Clone, Copy, Debug)]
enum Request {
    Logout,
    Login,
}

#[derive(Clone, Copy, Debug)]
enum WaitsFor {
    /// The family lock of a refresh with the same cookie.
    Refresh,
    /// The subject lock that an erasure takes after that refresh.
    Erasure,
}

impl Sessions {
    async fn send_as(&self, request: Request, cookie: &str) -> Result<Answer, TestError> {
        match request {
            Request::Logout => self.call("logout", Some(cookie), None).await,
            Request::Login => self.login(QUOTED_SUBJECT, Some(cookie)).await,
        }
    }

    async fn holds_a_refresh(&self, cookie: &str) -> Result<HeldRefresh, TestError> {
        self.idp.hold();
        let refresh = self.start_refresh(cookie);
        self.idp.holds(1).await?;
        Ok(refresh)
    }
}

type HeldRefresh = JoinHandle<Result<Answer, TestError>>;

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn requests_that_wait_for_a_lock_leave_connections_to_a_stranger() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::with_connections(postgres.connection_url(), CONNECTIONS).await?;
    for (request, waits_for) in [
        (Request::Logout, WaitsFor::Refresh),
        (Request::Login, WaitsFor::Refresh),
        (Request::Logout, WaitsFor::Erasure),
        (Request::Login, WaitsFor::Erasure),
    ] {
        let case = format!("{request:?} waits for {waits_for:?}");
        let shared = sessions.sign_in(QUOTED_SUBJECT).await?;
        let mut cookies = Vec::new();
        for _ in 0..WAITING_REQUESTS {
            cookies.push(match waits_for {
                WaitsFor::Refresh => shared.clone(),
                WaitsFor::Erasure => sessions.sign_in(QUOTED_SUBJECT).await?,
            });
        }
        let refresh = sessions.holds_a_refresh(&shared).await?;
        let erasure = match waits_for {
            WaitsFor::Refresh => None,
            WaitsFor::Erasure => {
                let erasure = sessions.start_erasure(QUOTED_SUBJECT, Eraser::Pool);
                sessions.lock_waiters(1).await?;
                Some(erasure)
            }
        };
        let mut requests = JoinSet::new();
        for cookie in cookies {
            let sessions = sessions.clone();
            requests.spawn(async move { sessions.send_as(request, &cookie).await });
        }
        tokio::time::sleep(Duration::from_millis(200)).await;

        let stranger = sessions.login(STRANGER, None);
        let answer = tokio::time::timeout(Duration::from_secs(3), stranger).await;

        assert!(matches!(answer, Ok(Ok((StatusCode::OK, _)))), "{case}");
        tokio::time::sleep(PAST_QUEUE).await;
        sessions.idp.release();
        assert_eq!(refresh.await??.0, StatusCode::OK, "{case}");
        let (mut refused, mut served) = (0, 0);
        for answer in requests.join_all().await {
            match answer? {
                (StatusCode::SERVICE_UNAVAILABLE, None) => refused += 1,
                (status, Some(_)) if status.is_success() => served += 1,
                other => return Err(format!("{case}: {other:?}").into()),
            }
        }
        assert_eq!((refused, served), (WAITING_REQUESTS - 1, 1), "{case}");
        if let Some(erasure) = erasure {
            erasure.await??;
        }
        erase_subject_browser_sessions(&sessions.pool, QUOTED_SUBJECT).await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn abandoned_requests_keep_their_turn_while_their_connection_waits() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::with_connections(postgres.connection_url(), CONNECTIONS).await?;
    let cookie = sessions.sign_in(QUOTED_SUBJECT).await?;
    let refresh = sessions.holds_a_refresh(&cookie).await?;
    for _ in 0..WAITING_REQUESTS {
        let logout = sessions.send_as(Request::Logout, &cookie);
        let abandoned = tokio::time::timeout(Duration::from_millis(200), logout).await;
        assert!(abandoned.is_err(), "the logout did not wait");
    }

    let stranger = sessions.login(STRANGER, None);
    let answer = tokio::time::timeout(Duration::from_secs(3), stranger).await;

    assert!(matches!(answer, Ok(Ok((StatusCode::OK, _)))));
    sessions.idp.release();
    assert_eq!(refresh.await??.0, StatusCode::OK);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_refused_logout_keeps_the_cookie_for_a_retry() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::with_connections(postgres.connection_url(), 4).await?;
    let cookie = sessions.sign_in(QUOTED_SUBJECT).await?;
    let refresh = sessions.holds_a_refresh(&cookie).await?;
    let waiting = sessions.clone();
    let shared = cookie.clone();
    let first = tokio::spawn(async move { waiting.send_as(Request::Logout, &shared).await });
    sessions.lock_waiters(1).await?;

    let second = send(&sessions.app, request("logout", Some(&cookie), None)?);
    let refused = tokio::time::timeout(WAIT_LIMIT, second).await??;

    assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(refused.headers()[RETRY_AFTER], "1");
    assert_eq!(set_cookie(&refused), None);
    assert_eq!(json(refused).await?["error"]["code"], "unavailable");
    first.abort();
    sessions.idp.release();
    assert_eq!(refresh.await??.0, StatusCode::OK);
    let retried = sessions.send_as(Request::Logout, &cookie).await?;
    assert_eq!(retried.0, StatusCode::NO_CONTENT);
    assert_eq!(sessions.rows_of(QUOTED_SUBJECT).await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn waits_in_another_database_do_not_count() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let mine = PgPool::connect(postgres.connection_url()).await?;
    drop_foreign_database(&mine).await?;
    sqlx::query("CREATE DATABASE baukit_auth_foreign_waits")
        .execute(&mine)
        .await?;
    let counted = count_beside_a_waiter_in(&mine, "baukit_auth_foreign_waits").await;
    drop_foreign_database(&mine).await?;
    assert_eq!(counted?, 0);
    Ok(())
}

async fn drop_foreign_database(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("DROP DATABASE IF EXISTS baukit_auth_foreign_waits WITH (FORCE)")
        .execute(pool)
        .await?;
    Ok(())
}

/// The waiters that a test in the database of `mine` sees while a session of `database` waits.
async fn count_beside_a_waiter_in(mine: &PgPool, database: &str) -> Result<i64, TestError> {
    const LOCK: &str = "SELECT pg_advisory_xact_lock(1)";
    let options = mine.connect_options().as_ref().clone().database(database);
    let foreign = PgPoolOptions::new().connect_with(options).await?;
    let mut holder = foreign.begin().await?;
    sqlx::query(LOCK).execute(&mut *holder).await?;
    let queued = foreign.clone();
    let waiter = tokio::spawn(async move { sqlx::query(LOCK).execute(&queued).await });
    tokio::time::timeout(WAIT_LIMIT, async {
        while waiting_in(&foreign).await? == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok::<_, sqlx::Error>(())
    })
    .await??;

    let counted = waiting_in(mine).await?;

    holder.rollback().await?;
    waiter.await??;
    foreign.close().await;
    Ok(counted)
}
