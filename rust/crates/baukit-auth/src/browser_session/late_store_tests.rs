//! Which connections the attempts to store a rotated token use, and what they leave behind.

use std::sync::atomic::AtomicU64;

use baukit_credential_vault::managed::PostgresKeyRingStore;
use sqlx::{PgPool, postgres::PgPoolOptions};

use super::{
    super::{
        super::{ring_tests, store::subject_key},
        erasure::waiting_in,
        memory_store::SLOW_COMMIT,
    },
    answers::{SWALLOWED, slow_link},
    *,
};

const POLL: Duration = Duration::from_millis(20);
/// Longer than any wait that a test expects to end.
pub(super) const PATIENCE: Duration = Duration::from_secs(60);

fn in_use(pool: &PgPool) -> usize {
    (pool.size() as usize).saturating_sub(pool.num_idle())
}

pub(super) async fn eventually<F: Future<Output = Result<bool, TestError>>>(
    what: &str,
    mut holds: impl FnMut() -> F,
) -> TestResult {
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while !holds().await? {
        if tokio::time::Instant::now() > deadline {
            return Err(format!("still not so: {what}").into());
        }
        sleep(POLL).await;
    }
    Ok(())
}

pub(super) async fn pool_of(connections: u32, url: &str) -> Result<PgPool, TestError> {
    let pool = PgPoolOptions::new().max_connections(connections);
    Ok(pool.connect(url).await?)
}

/// Calls the function `at_commit` of a test when a commit of a reservation ends.
const AT_RESERVATION: &str = "CREATE CONSTRAINT TRIGGER at_commit
    AFTER INSERT ON baukit_auth_browser_sessions DEFERRABLE INITIALLY DEFERRED FOR EACH ROW
    WHEN (NEW.refresh_token IS NULL) EXECUTE FUNCTION at_commit();";

/// Holds the lock that commits wait for until the returned connection closes.
pub(super) async fn closed_gate(url: &str) -> Result<sqlx::PgConnection, TestError> {
    use sqlx::Connection as _;

    let mut gate = sqlx::PgConnection::connect(url).await?;
    sqlx::query("SELECT pg_advisory_lock(4711)")
        .execute(&mut gate)
        .await?;
    Ok(gate)
}

/// Commits that fire `trigger` wait in the database until the returned connection closes.
pub(super) async fn stall_commits(
    url: &str,
    trigger: &'static str,
) -> Result<sqlx::PgConnection, TestError> {
    let mut gate = closed_gate(url).await?;
    sqlx::raw_sql(
        "CREATE FUNCTION at_commit() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN PERFORM pg_advisory_xact_lock_shared(4711); RETURN NULL; END $$;",
    )
    .execute(&mut gate)
    .await?;
    sqlx::raw_sql(trigger).execute(&mut gate).await?;
    Ok(gate)
}

pub(super) async fn successors(pool: &PgPool) -> Result<i64, TestError> {
    let count = "SELECT count(*) FROM baukit_auth_browser_sessions
        WHERE id <> family_id AND refresh_token IS NOT NULL";
    Ok(sqlx::query_scalar(count).fetch_one(pool).await?)
}

#[tokio::test(start_paused = true)]
async fn a_commit_that_goes_through_after_the_answer_counts() -> TestResult {
    let site = Site::in_memory().await?;
    let cookie = site.sign_in(None).await?;
    site.store.slow_commits.store(1, Ordering::SeqCst);

    let (status, _) = site.refresh(&cookie).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    sleep(SLOW_COMMIT).await;

    assert_eq!(site.store.snapshot().await.len(), 2);
    assert!(!site.idp.revoked("0-1"));
    assert_eq!(site.refresh(&cookie).await?.0, StatusCode::OK);
    assert_eq!(site.idp.refreshes.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn attempts_that_hang_one_after_another_do_not_end_the_session() -> TestResult {
    let site = Site::in_memory().await?;
    let cookie = site.sign_in(None).await?;
    site.store.hanging_commits.store(3, Ordering::SeqCst);

    let (status, _) = site.refresh(&cookie).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    sleep(Duration::from_secs(100)).await;

    assert_eq!(site.refresh(&cookie).await?.0, StatusCode::OK);
    assert!(site.idp.is_live(0));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn locks_that_others_hold_for_a_moment_do_not_use_up_the_attempts() -> TestResult {
    let site = Site::in_memory().await?;
    let cookie = site.sign_in(None).await?;
    let refreshing = site.start_rotation(&cookie).await;
    site.fail_commits(1);
    let others = tokio::spawn(Arc::clone(&site.store.rows).lock_owned());
    site.idp.released.notify_one();
    let others = others.await?;
    sleep(Duration::from_millis(700)).await;
    drop(others);

    assert_eq!(refreshing.await??.0, StatusCode::OK);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn an_owner_stores_its_token_although_another_request_took_over() -> TestResult {
    let site = Site::in_memory().await?;
    let cookie = site.sign_in(None).await?;
    unstored(&site, &cookie).await?;
    let mut rows = site.store.rows.lock().await;
    let reservation = rows.values_mut().find(|row| row.rotated_to.is_some());
    reservation.ok_or("the reservation")?.secret_hash = vec![7; 32];
    drop(rows);

    sleep(Duration::from_secs(3)).await;

    assert_eq!(site.refresh(&cookie).await?.0, StatusCode::OK);
    assert_eq!(site.idp.refreshes.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn stalled_commits_leave_connections_to_others() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = pool_of(CONNECTIONS, postgres.connection_url()).await?;
    let site = on_postgres(&pool).await?;
    let mut cookies = Vec::new();
    for _ in 0..12 {
        cookies.push(site.sign_in(None).await?);
    }
    let gate = stall_commits(postgres.connection_url(), AT_COMMIT).await?;

    let refreshes: Vec<_> = cookies.iter().map(|c| site.start_refresh(c)).collect();
    let mut most = 0;
    while !refreshes.iter().all(tokio::task::JoinHandle::is_finished) {
        most = most.max(in_use(&pool));
        sleep(POLL).await;
    }
    for refresh in refreshes {
        assert_eq!(refresh.await??.0, StatusCode::SERVICE_UNAVAILABLE);
    }
    assert!(most < CONNECTIONS as usize, "{most} connections in use");

    drop(gate);
    for (session, cookie) in cookies.iter().enumerate() {
        eventually("the session goes on", || async {
            Ok(site.refresh(cookie).await?.0 == StatusCode::OK)
        })
        .await?;
        assert!(site.idp.is_live(session));
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn refreshes_that_wait_for_the_idp_do_not_delay_a_late_store() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = pool_of(3, postgres.connection_url()).await?;
    let site = on_postgres(&pool).await?;
    let cookie = site.sign_in(None).await?;
    let other = site.sign_in(None).await?;
    fail_postgres_commits(&pool, 3).await?;
    let (status, _) = site.refresh(&cookie).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    site.idp.hold(Hold::Before);
    let refreshing = site.start_refresh(&other);
    site.idp.entered.notified().await;

    eventually("the token is stored", || async {
        Ok(successors(&pool).await? == 1)
    })
    .await?;

    assert!(!refreshing.is_finished());
    site.idp.released.notify_one();
    assert_eq!(refreshing.await??.0, StatusCode::OK);
    assert_eq!(site.refresh(&cookie).await?.0, StatusCode::OK);
    Ok(())
}

/// Every refresh turn but the one that the token needs waits for the IdP, and the token's commits
/// fail for a while.
#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_late_store_leaves_a_connection_of_a_small_pool_to_others() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    for connections in 1..=5 {
        let pool = pool_of(connections, postgres.connection_url()).await?;
        let site = on_postgres(&pool).await?;
        let cookie = site.sign_in(None).await?;
        let other = site.sign_in(None).await?;
        let before = successors(&pool).await?;
        fail_postgres_commits(&pool, 6).await?;
        let (status, _) = site.refresh(&cookie).await?;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        let held = if connections >= 3 {
            site.idp.hold(Hold::Before);
            let refreshing = site.start_refresh(&other);
            site.idp.entered.notified().await;
            Some(refreshing)
        } else {
            None
        };

        let mut longest = Duration::ZERO;
        let started = std::time::Instant::now();
        while successors(&pool).await? == before {
            let asked = std::time::Instant::now();
            drop(pool.acquire().await?);
            longest = longest.max(asked.elapsed());
            let waited = started.elapsed();
            assert!(
                waited < Duration::from_secs(15),
                "{connections}: {waited:?}"
            );
            sleep(POLL).await;
        }
        assert!(
            longest < Duration::from_secs(1),
            "{connections}: {longest:?}"
        );

        if let Some(held) = held {
            site.idp.released.notify_one();
            assert_eq!(held.await??.0, StatusCode::OK);
        }
        assert_eq!(site.refresh(&cookie).await?.0, StatusCode::OK);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_attempt_that_waits_for_a_lock_ends_on_the_server() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = pool_of(CONNECTIONS, postgres.connection_url()).await?;
    let site = on_postgres(&pool).await?;
    site.sign_in(None).await?;
    let head: Uuid = sqlx::query_scalar("SELECT id FROM baukit_auth_browser_sessions")
        .fetch_one(&pool)
        .await?;
    let access = SessionAccess::Presented(head);
    let _holder = site.store.begin(&access).await?;
    let backend = Arc::new(Arc::new(Semaphore::new(1)).acquire_owned().await?);

    let attempt = site.store.begin_bounded(&access, backend, PATIENCE);

    let ended = tokio::time::timeout(Duration::from_secs(6), attempt).await?;
    assert!(ended.is_err(), "another transaction has the lock");
    eventually("the server gave up", || async {
        Ok(waiting_in(&pool).await? == 0)
    })
    .await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_error_that_stays_gives_the_reservation_back() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = PgPool::connect(postgres.connection_url()).await?;
    let site = on_postgres(&pool).await?;
    let cookie = site.sign_in(None).await?;
    sqlx::raw_sql(
        "ALTER TABLE baukit_auth_browser_sessions
             ADD CONSTRAINT no_successor CHECK (id = family_id OR refresh_token IS NULL);",
    )
    .execute(&pool)
    .await?;

    let (status, _) = site.refresh(&cookie).await?;

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM baukit_auth_browser_sessions")
        .fetch_one(&pool)
        .await?;
    assert_eq!(rows, 1, "no reservation is left");
    assert_eq!(site.refresh(&cookie).await?.0, StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_new_sign_in_counts_on_the_clock_of_the_database() -> TestResult {
    for ahead in [-600, 600] {
        for signs_in_again in [false, true] {
            let site = Site::in_memory().await?;
            let other = site.peer(ahead)?;
            other.sign_in(None).await?;
            site.wait(60).await?;
            let cookie = site.sign_in(None).await?;
            unstored(&site, &cookie).await?;
            site.logout(&cookie).await?;
            if signs_in_again {
                other.sign_in(None).await?;
            }

            sleep(Duration::from_secs(3)).await;

            let case = format!("{ahead} s ahead, signs in again: {signs_in_again}");
            assert_eq!(site.idp.revoked("1-1"), !signs_in_again, "{case}");
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn only_a_newer_live_family_of_the_subject_is_a_new_sign_in() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = PgPool::connect(postgres.connection_url()).await?;
    let site = on_postgres(&pool).await?;
    let access = SessionAccess::Presented(Uuid::now_v7());
    for (change, is_new) in [
        ("UPDATE baukit_auth_browser_sessions SET subject = subject", true),
        (
            "UPDATE baukit_auth_browser_sessions SET created_at = created_at - interval '1 microsecond'",
            false,
        ),
        (
            "UPDATE baukit_auth_browser_sessions SET revoked_at = now(), ring = NULL, key_version = NULL,
                 record_id = NULL, refresh_token = NULL, id_token = NULL",
            false,
        ),
        ("UPDATE baukit_auth_browser_sessions SET subject = 'bob'", false),
        ("UPDATE baukit_auth_browser_sessions SET id = gen_random_uuid()", false),
    ] {
        site.sign_in(None).await?;
        let (family, since): (Uuid, jiff_sqlx::Timestamp) =
            sqlx::query_as("SELECT family_id, created_at FROM baukit_auth_browser_sessions")
                .fetch_one(&pool)
                .await?;
        sqlx::raw_sql(change).execute(&pool).await?;
        let mut transaction = site.store.begin(&access).await?;
        for (own, expected) in [(Uuid::now_v7(), is_new), (family, false)] {
            let found = transaction
                .signed_in_since(SUBJECT, own, since.to_jiff())
                .await?;
            assert_eq!(found, expected, "{change}, own family: {}", own == family);
        }
        drop(transaction);
        sqlx::raw_sql("DELETE FROM baukit_auth_browser_sessions")
            .execute(&pool)
            .await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_instance_with_a_fast_clock_reads_the_times_of_the_database() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = PgPool::connect(postgres.connection_url()).await?;
    let site = on_postgres(&pool).await?;
    let now = async || -> Result<Timestamp, TestError> {
        let now: jiff_sqlx::Timestamp = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&pool)
            .await?;
        Ok(now.to_jiff())
    };
    site.clock.advance(SignedDuration::from_hours(1));
    let before = now().await?;
    let cookie = site.sign_in(None).await?;
    let (id, created_at): (Uuid, jiff_sqlx::Timestamp) =
        sqlx::query_as("SELECT id, created_at FROM baukit_auth_browser_sessions")
            .fetch_one(&pool)
            .await?;
    assert!((before..=now().await?).contains(&created_at.to_jiff()));
    sqlx::raw_sql(
        "UPDATE baukit_auth_browser_sessions
             SET created_at = created_at - interval '1 hour',
                 last_used_at = created_at - interval '1 hour'",
    )
    .execute(&pool)
    .await?;
    let access = SessionAccess::Presented(id);
    let mut transaction = site.store.begin(&access).await?;
    let before = now().await?;
    let timed = transaction.lock_timed(id).await?.ok_or("the row")?;
    assert!((before..=now().await?).contains(&timed.read_at));
    assert_eq!(timed.refreshed_at, timed.row.created_at);
    drop(transaction);

    let before = now().await?;
    assert_eq!(site.refresh(&cookie).await?.0, StatusCode::OK);
    let after = now().await?;
    let mut transaction = site.store.begin(&access).await?;
    let timed = transaction.lock_timed(id).await?.ok_or("the row")?;
    assert!((before..=after).contains(&timed.refreshed_at));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erasure_between_the_reservation_and_the_idp_call_ends_the_refresh() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = pool_of(CONNECTIONS, postgres.connection_url()).await?;
    let site = on_postgres(&pool).await?;
    let cookie = site.sign_in(None).await?;
    let gate = stall_commits(postgres.connection_url(), AT_RESERVATION).await?;
    let refreshing = site.start_refresh(&cookie);
    eventually("the reservation's commit waits", || async {
        Ok(waiting_in(&pool).await? == 1)
    })
    .await?;
    let eraser = pool.clone();
    let erasing =
        tokio::spawn(async move { erase_subject_browser_sessions(&eraser, SUBJECT).await });
    eventually("the erasure is next", || async {
        Ok(waiting_in(&pool).await? == 2)
    })
    .await?;

    drop(gate);

    assert_eq!(erasing.await??, 2, "the head and its reservation");
    assert_eq!(refreshing.await??.0, StatusCode::UNAUTHORIZED);
    assert_eq!(site.idp.refreshes.load(Ordering::SeqCst), 0);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM baukit_auth_browser_sessions")
        .fetch_one(&pool)
        .await?;
    assert_eq!(rows, 0);
    Ok(())
}

async fn head(pool: &PgPool) -> Result<SessionAccess, TestError> {
    let id = sqlx::query_scalar("SELECT id FROM baukit_auth_browser_sessions")
        .fetch_one(pool)
        .await?;
    Ok(SessionAccess::Presented(id))
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_transaction_that_nobody_continues_blocks_its_session_for_seconds_only() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = pool_of(CONNECTIONS, postgres.connection_url()).await?;
    let site = on_postgres(&pool).await?;
    let cookie = site.sign_in(None).await?;
    let access = head(&pool).await?;
    let abandoned = site.store.begin(&access).await?;

    let refresh = tokio::time::timeout(Duration::from_secs(15), site.refresh(&cookie)).await;

    let (status, newest) = refresh.map_err(|_| "the session stayed blocked")??;
    assert_eq!(status, StatusCode::OK);
    assert!(abandoned.commit().await.is_err());
    assert_eq!(site.refresh(&newest).await?.0, StatusCode::OK);
    assert_eq!(site.idp.refreshes.load(Ordering::SeqCst), 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_slow_idp_does_not_cost_the_refresh_its_transaction() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = pool_of(CONNECTIONS, postgres.connection_url()).await?;
    let site = on_postgres(&pool).await?;
    let cookie = site.sign_in(None).await?;
    site.idp.hold(Hold::Before);
    let refreshing = site.start_refresh(&cookie);
    site.idp.entered.notified().await;
    if let Ok(mut sessions) = site.idp.sessions.lock() {
        sessions.clear();
    }

    let eraser = pool.clone();
    let erasing =
        tokio::spawn(async move { erase_subject_browser_sessions(&eraser, SUBJECT).await });
    sleep(Duration::from_secs(12)).await;
    site.idp.released.notify_one();

    assert_eq!(refreshing.await??.0, StatusCode::UNAUTHORIZED);
    assert_eq!(erasing.await??, 1, "the erasure waited for the refresh");
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_session_transaction_leaves_no_idle_limit_on_its_connection() -> TestResult {
    const LIMIT: &str = "SELECT concat(pg_backend_pid(), ' ',
        current_setting('idle_in_transaction_session_timeout'), ' ', current_setting('lock_timeout'))";
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = pool_of(1, postgres.connection_url()).await?;
    let site = on_postgres(&pool).await?;
    site.sign_in(None).await?;
    let access = head(&pool).await?;
    sqlx::raw_sql("SET idle_in_transaction_session_timeout = '42s'; SET lock_timeout = '41s'")
        .execute(&pool)
        .await?;
    let before: String = sqlx::query_scalar(LIMIT).fetch_one(&pool).await?;
    assert!(before.ends_with(" 42s 41s"), "{before}");

    site.store.begin(&access).await?.commit().await?;
    let committed: String = sqlx::query_scalar(LIMIT).fetch_one(&pool).await?;
    drop(site.store.begin(&access).await?);
    let rolled_back: String = sqlx::query_scalar(LIMIT).fetch_one(&pool).await?;
    let backend = Arc::new(Arc::new(Semaphore::new(1)).acquire_owned().await?);
    let bounded = site.store.begin_bounded(&access, backend, PATIENCE).await?;
    bounded.commit().await?;
    let bounded: String = sqlx::query_scalar(LIMIT).fetch_one(&pool).await?;
    erase_subject_browser_sessions(&pool, SUBJECT).await?;
    let erased: String = sqlx::query_scalar(LIMIT).fetch_one(&pool).await?;

    for after in [committed, rolled_back, bounded, erased] {
        assert_eq!(after, before);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_connection_that_the_idle_limit_ended_leaves_the_pool() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .test_before_acquire(false)
        .connect(postgres.connection_url())
        .await?;
    let site = on_postgres(&pool).await?;
    site.sign_in(None).await?;
    let access = head(&pool).await?;
    let committed = site.store.begin(&access).await?;
    sleep(Duration::from_secs(12)).await;
    assert!(committed.commit().await.is_err());
    sqlx::query("SELECT 1").execute(&pool).await?;

    let dropped = site.store.begin(&access).await?;
    sleep(Duration::from_secs(12)).await;
    drop(dropped);

    sqlx::query("SELECT 1").execute(&pool).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn abandoned_requests_that_queue_for_a_session_give_up_together() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = pool_of(CONNECTIONS, postgres.connection_url()).await?;
    let site = on_postgres(&pool).await?;
    let cookie = site.sign_in(None).await?;
    let access = head(&pool).await?;
    let _abandoned = site.store.begin(&access).await?;
    let mut queued = Vec::new();
    for _ in 0..3 {
        let (store, access) = (Arc::clone(&site.store), access.clone());
        queued.push(tokio::spawn(async move {
            let _abandoned = store.begin(&access).await;
            std::future::pending::<()>().await;
        }));
    }
    eventually("the requests wait", || async {
        Ok(waiting_in(&pool).await? == 3)
    })
    .await?;

    let served = tokio::time::timeout(Duration::from_secs(36), async {
        loop {
            match site.refresh(&cookie).await? {
                (StatusCode::SERVICE_UNAVAILABLE, _) => {}
                (status, newest) => return Ok::<_, TestError>((status, newest)),
            }
        }
    })
    .await;

    let (status, newest) = served.map_err(|_| "each abandoned request blocked the session")??;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(site.refresh(&newest).await?.0, StatusCode::OK);
    assert_eq!(site.idp.refreshes.load(Ordering::SeqCst), 2);
    for request in queued {
        request.abort();
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_refresh_that_waits_too_long_for_the_lock_fails_and_keeps_the_session() -> TestResult {
    fails_after_a_long_wait_for_the_lock("refresh").await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_sign_out_that_waits_too_long_for_the_lock_fails_and_keeps_the_session() -> TestResult {
    fails_after_a_long_wait_for_the_lock("logout").await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_exchange_that_waits_too_long_for_the_lock_fails_and_keeps_the_session() -> TestResult {
    fails_after_a_long_wait_for_the_lock("exchange").await
}

async fn fails_after_a_long_wait_for_the_lock(path: &str) -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = pool_of(CONNECTIONS, postgres.connection_url()).await?;
    let site = on_postgres(&pool).await?;
    let cookie = site.sign_in(None).await?;
    let access = head(&pool).await?;
    let backend = Arc::new(Arc::new(Semaphore::new(1)).acquire_owned().await?);
    let holder = site.store.begin_bounded(&access, backend, PATIENCE).await?;
    let body = exchange_body();
    let body = (path == "exchange").then_some(&body);
    let refused = send(&site.app, request(path, Some(&cookie), body)?);

    let (refused, erased) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(refused, erase_subject_browser_sessions(&pool, SUBJECT))
    })
    .await?;

    let refused = refused?;
    assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(set_cookie(&refused), None);
    let error = erased.err().ok_or("the erasure did not wait")?;
    let code = error
        .as_database_error()
        .and_then(sqlx::error::DatabaseError::code);
    assert_eq!(code.as_deref(), Some("55P03"));
    holder.commit().await?;
    assert_eq!(site.refresh(&cookie).await?.0, StatusCode::OK);
    assert_eq!(site.idp.refreshes.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_sign_out_reads_the_keys_before_it_takes_its_connection() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = pool_of(CONNECTIONS, postgres.connection_url()).await?;
    let site = on_postgres(&pool).await?;
    let cookie = site.sign_in(None).await?;
    let small = pool_of(1, postgres.connection_url()).await?;
    let unread = ring_tests::keys(PostgresKeyRingStore::new(small.clone()))?;
    let store = PostgresSessionStore::new(small, unread);
    let restarted = Site::new(store, Arc::clone(&site.idp), Arc::clone(&site.clock))?;

    restarted.logout(&cookie).await?;

    assert!(site.idp.revoked("0-0"));
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM baukit_auth_browser_sessions")
        .fetch_one(&pool)
        .await?;
    assert_eq!(rows, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_swallowed_read_of_the_keys_gives_its_place_back() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = pool_of(CONNECTIONS, postgres.connection_url()).await?;
    let site = on_postgres(&pool).await?;
    let cookie = site.sign_in(None).await?;
    let delay = Arc::new(AtomicU64::new(0));
    let url = slow_link(postgres.connection_url(), Arc::clone(&delay)).await?;
    let linked = PgPoolOptions::new()
        .max_connections(1)
        .test_before_acquire(false)
        .connect(&url)
        .await?;
    let unread = ring_tests::keys(PostgresKeyRingStore::new(linked.clone()))?;
    let store = PostgresSessionStore::new(linked, unread);
    let restarted = Site::new(store, Arc::clone(&site.idp), Arc::clone(&site.clock))?;

    delay.store(SWALLOWED, Ordering::SeqCst);
    let refused = tokio::time::timeout(PATIENCE, restarted.refresh(&cookie)).await??;
    delay.store(0, Ordering::SeqCst);

    assert_eq!(refused.0, StatusCode::SERVICE_UNAVAILABLE);
    let served = tokio::time::timeout(Duration::from_secs(20), restarted.refresh(&cookie)).await;
    let (status, _) = served.map_err(|_| "the read kept its place in the pool")??;
    assert_eq!(status, StatusCode::OK);
    Ok(())
}

/// Swallows the only connection of an instance while its request waits for the subject's lock, and
/// returns the answer. The instance then has to serve the session, because its pool has room again.
async fn swallowed<T, F>(call: impl FnOnce(PgPool, Router, String) -> F) -> Result<T, TestError>
where
    T: Send + 'static,
    F: Future<Output = Result<T, TestError>> + Send + 'static,
{
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = pool_of(CONNECTIONS, postgres.connection_url()).await?;
    let delay = Arc::new(AtomicU64::new(0));
    let url = slow_link(postgres.connection_url(), Arc::clone(&delay)).await?;
    let linked = pool_of(1, &url).await?;
    let site = on_postgres(&linked).await?;
    let cookie = site.sign_in(None).await?;
    let mut holder = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(subject_key(SUBJECT))
        .execute(&mut *holder)
        .await?;
    let calling = tokio::spawn(call(linked.clone(), site.app.clone(), cookie.clone()));
    eventually("the request waits", || async {
        Ok(waiting_in(&pool).await? == 1)
    })
    .await?;

    delay.store(SWALLOWED, Ordering::SeqCst);
    holder.commit().await?;
    let answer = tokio::time::timeout(PATIENCE, calling).await;
    delay.store(0, Ordering::SeqCst);

    let answer = answer.map_err(|_| "the request waited for a dead connection")???;
    let served = tokio::time::timeout(Duration::from_secs(20), site.refresh(&cookie)).await;
    let (status, _) = served.map_err(|_| "the dead connection kept its place in the pool")??;
    assert_eq!(status, StatusCode::OK);
    Ok(answer)
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_refresh_on_a_swallowed_connection_answers_and_frees_its_place() -> TestResult {
    let (status, _) =
        swallowed(|_, app, cookie| async move { refresh_on(&app, &cookie).await }).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_sign_out_on_a_swallowed_connection_answers_and_frees_its_place() -> TestResult {
    let refused = swallowed(|_, app, cookie| async move {
        send(&app, request("logout", Some(&cookie), None)?).await
    })
    .await?;
    assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(set_cookie(&refused), None);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erasure_on_a_swallowed_connection_fails_and_frees_its_place() -> TestResult {
    let erased =
        swallowed(
            |pool, _, _| async move { Ok(erase_subject_browser_sessions(&pool, SUBJECT).await) },
        )
        .await?;
    assert!(matches!(erased, Err(sqlx::Error::Io(_))), "{erased:?}");
    Ok(())
}
