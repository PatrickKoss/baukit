//! What an instance does about the challenges of its reservations.

use std::sync::atomic::AtomicU64;

use sqlx::{
    ConnectOptions as _, PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};

use super::{
    super::{
        super::{
            connection_limits::{ConnectionLimits, MAX_ANSWERS},
            store::{AnswerShare, Claim},
        },
        erasure::waiting_in,
    },
    late_store::{PATIENCE, eventually, pool_of, stall_commits},
    refresh::CapturedLogs,
    *,
};

/// Rotates at the IdP and loses the database before the token is stored.
async fn cut_off(site: &Site<MemoryStore>, cookie: &str) -> TestResult {
    let refreshing = site.start_rotation(cookie).await;
    site.database_away(true);
    site.idp.released.notify_one();
    assert_eq!(refreshing.await??.0, StatusCode::SERVICE_UNAVAILABLE);
    Ok(())
}

async fn reservation(site: &Site<MemoryStore>) -> Result<SessionRow, TestError> {
    let rows = site.store.rows.lock().await;
    let reservation = rows.values().find(|row| row.rotated_to.is_some());
    Ok(reservation.ok_or("the reservation")?.clone())
}

#[tokio::test(start_paused = true)]
async fn an_owner_that_answers_keeps_its_reservation() -> TestResult {
    let site = Site::in_memory().await?;
    let other = site.peer(0)?;
    let cookie = site.sign_in(None).await?;
    site.fail_commits(usize::MAX);
    site.store.failing_answers.store(8, Ordering::SeqCst);
    let (status, _) = site.refresh(&cookie).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    for _ in 0..20 {
        let (status, _) = other.refresh(&cookie).await?;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        site.wait(2).await?;
        sleep(Duration::from_millis(500)).await;
    }

    site.fail_commits(0);
    sleep(Duration::from_secs(2)).await;

    assert_eq!(other.refresh(&cookie).await?.0, StatusCode::OK);
    assert_eq!(site.idp.refreshes.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_process_that_stops_can_wait_until_its_tokens_are_stored() -> TestResult {
    let site = Site::in_memory().await?;
    let cookie = site.sign_in(None).await?;
    site.pending.clone().stored().await;
    site.fail_commits(usize::MAX);
    let (status, _) = site.refresh(&cookie).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let stored = tokio::spawn(site.pending.clone().stored());
    sleep(Duration::from_secs(20)).await;
    assert!(!stored.is_finished());
    assert_eq!(
        format!("{:?}", site.pending),
        "PendingRotations { count: 1 }"
    );

    site.fail_commits(0);
    stored.await?;

    let next = site.peer(0)?;
    assert_eq!(next.refresh(&cookie).await?.0, StatusCode::OK);
    assert_eq!(site.idp.refreshes.load(Ordering::SeqCst), 1);
    Ok(())
}

/// The task that answers ends with the runtime of the refresh that started it.
#[tokio::test(start_paused = true)]
async fn another_task_answers_once_the_first_one_is_gone() -> TestResult {
    let site = Site::in_memory().await?;
    let other = site.peer(0)?;
    let lost = site.sign_in(None).await?;
    let cookie = site.sign_in(None).await?;
    dies_during_a_refresh(&site, &lost, Hold::Before).await?;
    site.fail_commits(usize::MAX);
    assert_eq!(
        site.refresh(&cookie).await?.0,
        StatusCode::SERVICE_UNAVAILABLE
    );

    for _ in 0..20 {
        let (status, _) = other.refresh(&cookie).await?;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        other.wait(2).await?;
        sleep(Duration::from_secs(1)).await;
    }

    site.fail_commits(0);
    sleep(Duration::from_secs(2)).await;
    assert_eq!(other.refresh(&cookie).await?.0, StatusCode::OK);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_request_that_took_over_and_failed_gives_the_head_back_to_its_owner() -> TestResult {
    let site = Site::in_memory().await?;
    let other = site.peer(0)?;
    let cookie = site.sign_in(None).await?;
    cut_off(&site, &cookie).await?;
    let owner = reservation(&site).await?;
    site.idp.down.store(true, Ordering::SeqCst);
    look_until_it_lapses(&other, &cookie, 2).await?;
    let (status, _) = other.refresh(&cookie).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    site.idp.down.store(false, Ordering::SeqCst);

    let back = reservation(&site).await?;
    assert_eq!(back.secret_hash, owner.secret_hash);
    look_until_it_lapses(&other, &cookie, 0).await?;
    assert!(site.idp.is_live(0), "nobody sent the token meanwhile");

    site.fail_commits(usize::MAX);
    site.database_away(false);
    sleep(Duration::from_secs(2)).await;
    let answered = reservation(&site).await?;
    assert_eq!(answered.idle_expires_at, owner.idle_expires_at);

    site.fail_commits(0);
    sleep(Duration::from_secs(2)).await;
    assert_eq!(site.refresh(&cookie).await?.0, StatusCode::OK);
    assert!(site.idp.is_live(0));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_rotation_that_another_one_replaced_revokes_nothing() -> TestResult {
    let site = Site::in_memory().await?;
    let cookie = site.sign_in(None).await?;
    unstored(&site, &cookie).await?;
    let mut rows = site.store.rows.lock().await;
    let head = rows.values_mut().find(|row| row.rotated_to.is_none());
    head.ok_or("the head")?.rotated_to = Some(Uuid::now_v7());
    drop(rows);

    sleep(Duration::from_secs(3)).await;

    assert!(!site.idp.revoked("0-1"));
    assert_eq!(site.store.snapshot().await.len(), 1);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_slow_revocation_leaves_the_turns_to_other_tokens() -> TestResult {
    let site = Site::in_memory().await?;
    let kept = site.sign_in(None).await?;
    site.wait(60).await?;
    let mut cookies = Vec::new();
    for _ in 0..3 {
        cookies.push(site.sign_in(None).await?);
    }
    site.fail_commits(usize::MAX);
    for cookie in cookies.iter().chain([&kept]) {
        let (status, _) = site.refresh(cookie).await?;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    }
    for cookie in &cookies {
        site.logout(cookie).await?;
    }
    site.idp.revocations_hang.store(true, Ordering::SeqCst);
    site.fail_commits(0);
    sleep(Duration::from_secs(3)).await;

    assert!(site.idp.revoked("3-1"));
    assert_eq!(site.refresh(&kept).await?.0, StatusCode::OK);
    Ok(())
}

/// The database goes away between the reservation and the IdP's refusal.
#[tokio::test(start_paused = true)]
async fn a_reservation_that_nobody_needs_goes_once_the_database_is_back() -> TestResult {
    let site = Site::in_memory().await?;
    let cookie = site.sign_in(None).await?;
    site.idp.hold(Hold::Before);
    let refreshing = site.start_refresh(&cookie);
    site.idp.entered.notified().await;
    site.idp.down.store(true, Ordering::SeqCst);
    site.database_away(true);
    site.idp.released.notify_one();
    assert_eq!(refreshing.await??.0, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(site.store.reservations().await, 1);

    site.idp.down.store(false, Ordering::SeqCst);
    site.database_away(false);
    sleep(Duration::from_secs(2)).await;

    assert_eq!(site.store.reservations().await, 0);
    site.store.failing_answers.store(1, Ordering::SeqCst);
    sleep(Duration::from_secs(5)).await;
    let unasked = site.store.failing_answers.load(Ordering::SeqCst);
    assert_eq!(unasked, 1, "an instance without reservations asks nothing");
    assert_eq!(site.refresh(&cookie).await?.0, StatusCode::OK);
    Ok(())
}

/// Whoever takes over cannot tell whether the earlier owner rotated the head, so its reservation
/// has to stand until the challenge lapses again.
#[tokio::test(start_paused = true)]
async fn a_reservation_that_replaced_another_one_stays() -> TestResult {
    let site = Site::in_memory().await?;
    let other = site.peer(0)?;
    let cookie = site.sign_in(None).await?;
    cut_off(&site, &cookie).await?;
    look_until_it_lapses(&other, &cookie, 2).await?;
    site.idp.hold(Hold::Before);
    let taking_over = other.start_refresh(&cookie);
    site.idp.entered.notified().await;
    site.idp.down.store(true, Ordering::SeqCst);
    other.database_away(true);
    site.idp.released.notify_one();
    assert_eq!(taking_over.await??.0, StatusCode::SERVICE_UNAVAILABLE);

    other.database_away(false);
    sleep(Duration::from_secs(3)).await;

    assert_eq!(site.store.reservations().await, 1);
    Ok(())
}

/// The database has the reservation, and the request cannot take the locks after that.
#[tokio::test(start_paused = true)]
async fn a_refresh_that_never_gets_its_locks_gives_back_only_a_reservation_of_its_own() -> TestResult
{
    for takes_over in [false, true] {
        let site = Site::in_memory().await?;
        let other = site.peer(0)?;
        let cookie = site.sign_in(None).await?;
        if takes_over {
            cut_off(&site, &cookie).await?;
            look_until_it_lapses(&other, &cookie, 2).await?;
        }
        other.store.failing_holds.store(1, Ordering::SeqCst);
        let (status, _) = other.refresh(&cookie).await?;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(site.store.reservations().await, 1);

        sleep(Duration::from_secs(3)).await;

        let left = usize::from(takes_over);
        assert_eq!(site.store.reservations().await, left, "{takes_over}");
    }
    Ok(())
}

/// The commit that replaces the reservation of another request gets an error and arrives later.
#[tokio::test(start_paused = true)]
async fn a_takeover_whose_commit_arrives_after_its_error_keeps_its_reservation() -> TestResult {
    let site = Site::in_memory().await?;
    let other = site.peer(0)?;
    let cookie = site.sign_in(None).await?;
    cut_off(&site, &cookie).await?;
    let earlier = reservation(&site).await?;
    look_until_it_lapses(&other, &cookie, 2).await?;
    other.store.late_reservations.store(1, Ordering::SeqCst);
    let (status, _) = other.refresh(&cookie).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);

    sleep(Duration::from_secs(10)).await;

    let later = reservation(&site).await?;
    assert_ne!(later.secret_hash, earlier.secret_hash, "the commit arrived");
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn slow_answers_do_not_delay_the_next_ones() -> TestResult {
    let site = Site::in_memory().await?;
    let cookie = site.sign_in(None).await?;
    site.fail_commits(usize::MAX);
    site.store.slow_answers.store(true, Ordering::SeqCst);
    let (status, _) = site.refresh(&cookie).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    site.store.answers.store(0, Ordering::SeqCst);

    sleep(Duration::from_secs(20)).await;

    let answers = site.store.answers.load(Ordering::SeqCst);
    assert!((19..=21).contains(&answers), "{answers}");
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_reservation_whose_commit_arrives_after_its_error_goes() -> TestResult {
    let site = Site::in_memory().await?;
    let cookie = site.sign_in(None).await?;
    site.store.late_reservations.store(1, Ordering::SeqCst);
    let (status, _) = site.refresh(&cookie).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(site.store.reservations().await, 0);

    sleep(Duration::from_millis(5_600)).await;
    assert_eq!(site.store.reservations().await, 1, "the commit arrived");
    sleep(Duration::from_secs(1)).await;

    assert_eq!(site.refresh(&cookie).await?.0, StatusCode::OK);
    sleep(Duration::from_secs(30)).await;
    site.store.failing_answers.store(1, Ordering::SeqCst);
    sleep(Duration::from_secs(5)).await;
    let unasked = site.store.failing_answers.load(Ordering::SeqCst);
    assert_eq!(unasked, 1, "nobody looks for the row any more");
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_process_that_stops_waits_for_a_refresh_from_its_start() -> TestResult {
    let site = Site::in_memory().await?;
    let cookie = site.sign_in(None).await?;
    let locked = Arc::clone(&site.store.rows).lock_owned().await;
    let refreshing = site.start_refresh(&cookie);
    sleep(Duration::from_millis(1)).await;

    let stored = tokio::spawn(site.pending.clone().stored());
    sleep(Duration::from_millis(1)).await;
    assert!(!stored.is_finished());

    drop(locked);
    stored.await?;
    assert_eq!(refreshing.await??.0, StatusCode::OK);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn the_answers_go_on_after_a_panic() -> TestResult {
    let site = Site::in_memory().await?;
    let other = site.peer(0)?;
    let cookie = site.sign_in(None).await?;
    site.store.panicking_answers.store(2, Ordering::SeqCst);
    site.fail_commits(usize::MAX);
    let (status, _) = site.refresh(&cookie).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);

    for _ in 0..20 {
        let (status, _) = other.refresh(&cookie).await?;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        other.wait(2).await?;
        sleep(Duration::from_secs(1)).await;
    }
    Ok(())
}

/// Commits that change a row wait for the test.
const AT_ANSWER: &str = "CREATE CONSTRAINT TRIGGER at_commit
    AFTER UPDATE ON baukit_auth_browser_sessions DEFERRABLE INITIALLY DEFERRED FOR EACH ROW
    EXECUTE FUNCTION at_commit();";

fn share(keeps_connection: bool) -> AnswerShare {
    AnswerShare {
        backends: Arc::new(Semaphore::new(1)),
        keeps_connection,
    }
}

/// A challenged reservation, and the claim of its owner.
async fn challenged(pool: &PgPool, unchallenged: Timestamp) -> Result<Claim, TestError> {
    let claim = Claim {
        id: Uuid::now_v7(),
        owner: [Uuid::now_v7().into_bytes(); 2].concat(),
        unchallenged,
    };
    sqlx::query(
        "INSERT INTO baukit_auth_browser_sessions (id, secret_hash, family_id, subject, created_at,
             last_used_at, idle_expires_at, absolute_expires_at, rotated_to)
         VALUES ($1, $2, $1, 'alice', now(), now(), now() + interval '10 seconds', now(), $1)",
    )
    .bind(claim.id)
    .bind(&claim.owner)
    .execute(pool)
    .await?;
    Ok(claim)
}

async fn is_challenged(pool: &PgPool, claim: &Claim) -> Result<Option<bool>, TestError> {
    Ok(sqlx::query_scalar(
        "SELECT idle_expires_at < $2 FROM baukit_auth_browser_sessions WHERE id = $1",
    )
    .bind(claim.id)
    .bind(jiff_sqlx::Timestamp::from(claim.unchallenged))
    .fetch_optional(pool)
    .await?)
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_answer_that_commits_during_a_look_counts() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = pool_of(CONNECTIONS, postgres.connection_url()).await?;
    let site = on_postgres(&pool).await?;
    let cookie = site.sign_in(None).await?;
    dies_during_a_refresh(&site, &cookie, Hold::Before).await?;
    let (status, _) = site.refresh(&cookie).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);

    for lapsed in [false, true] {
        if lapsed {
            sqlx::query(
                "UPDATE baukit_auth_browser_sessions SET idle_expires_at = created_at
                 WHERE refresh_token IS NULL",
            )
            .execute(&pool)
            .await?;
        }
        let mut answer = pool.begin().await?;
        sqlx::query(
            "UPDATE baukit_auth_browser_sessions reservation
             SET idle_expires_at = head.idle_expires_at
             FROM baukit_auth_browser_sessions head WHERE head.id = reservation.rotated_to",
        )
        .execute(&mut *answer)
        .await?;
        let started = std::time::Instant::now();
        let looking = site.start_refresh(&cookie);
        eventually("the look waits for the answer", || async {
            Ok(waiting_in(&pool).await? == 1)
        })
        .await?;
        let polled = started.elapsed();
        assert!(lapsed || polled >= Duration::from_millis(500), "{polled:?}");

        answer.commit().await?;

        let (status, _) = looking.await??;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "lapsed: {lapsed}");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_answer_changes_only_the_reservations_of_its_owner() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = pool_of(CONNECTIONS, postgres.connection_url()).await?;
    let store = postgres_store(&pool).await?;
    let expiry = Timestamp::from_second(4_000_000_000)?;
    let [open, locked, taken, released, taken_released] = [
        challenged(&pool, expiry).await?,
        challenged(&pool, expiry).await?,
        challenged(&pool, expiry).await?,
        challenged(&pool, expiry).await?,
        challenged(&pool, expiry).await?,
    ];
    let by_another = |claim: &Claim| Claim {
        owner: vec![7; 32],
        ..claim.clone()
    };
    let mut holder = pool.begin().await?;
    sqlx::query("SELECT 1 FROM baukit_auth_browser_sessions WHERE id = $1 FOR UPDATE")
        .bind(locked.id)
        .execute(&mut *holder)
        .await?;
    let mut answers = store.answers(share(true));

    let still_held = [locked.clone()];
    assert!(
        store
            .answer(&mut answers, &[], &still_held)
            .await?
            .is_empty()
    );
    let deleted = store
        .answer(
            &mut answers,
            &[open.clone(), locked.clone(), by_another(&taken)],
            &[released.clone(), by_another(&taken_released)],
        )
        .await?;

    assert_eq!(deleted, [released.id]);
    for (claim, expected) in [
        (&open, Some(false)),
        (&locked, Some(true)),
        (&taken, Some(true)),
        (&released, None),
        (&taken_released, Some(true)),
    ] {
        assert_eq!(is_challenged(&pool, claim).await?, expected);
    }
    holder.rollback().await?;
    let deleted = store.answer(&mut answers, &[], &still_held).await?;
    assert_eq!(deleted, [locked.id]);
    assert_eq!(is_challenged(&pool, &locked).await?, None);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn answers_that_hang_make_room_for_others() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = pool_of(CONNECTIONS, postgres.connection_url()).await?;
    let store = postgres_store(&pool).await?;
    let expiry = Timestamp::from_second(4_000_000_000)?;
    let mut claims = Vec::new();
    for _ in 0..=MAX_ANSWERS {
        claims.push(challenged(&pool, expiry).await?);
    }
    let gate = stall_commits(postgres.connection_url(), AT_ANSWER).await?;
    let limits = ConnectionLimits::new(None, CONNECTIONS)?;

    let started = std::time::Instant::now();
    for claim in &claims[..MAX_ANSWERS] {
        let mut answers = store.answers(limits.answers());
        let claim = std::slice::from_ref(claim);
        assert!(store.answer(&mut answers, claim, &[]).await.is_err());
    }
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
    let hanging = i64::try_from(MAX_ANSWERS)?;
    assert_eq!(waiting_in(&pool).await?, hanging);

    let last = &claims[MAX_ANSWERS..];
    let mut answers = store.answers(limits.answers());
    let no_room = store.answer(&mut answers, &[], last).await;
    assert!(no_room.is_err(), "all tasks share the connections");

    tokio::time::pause();
    tokio::time::advance(Duration::from_mins(14)).await;
    tokio::time::resume();
    sleep(Duration::from_millis(100)).await;
    let mut answers = store.answers(limits.answers());
    let no_room = store.answer(&mut answers, &[], last).await;
    assert!(no_room.is_err(), "the database still works on them");

    tokio::time::pause();
    tokio::time::advance(Duration::from_mins(1)).await;
    tokio::time::resume();
    eventually("connections that stay silent no longer count", || async {
        let mut answers = store.answers(limits.answers());
        Ok(store.answer(&mut answers, &[], last).await.is_ok())
    })
    .await?;
    assert_eq!(is_challenged(&pool, &claims[MAX_ANSWERS]).await?, None);
    drop(gate);
    Ok(())
}

/// A delay that no test waits for. What either end of a connection sends then never arrives, and
/// neither learns that the other closed it.
pub(super) const SWALLOWED: u64 = 3_600_000;

/// Where to reach the database when each round trip takes `delay` milliseconds.
pub(super) async fn slow_link(url: &str, delay: Arc<AtomicU64>) -> Result<String, TestError> {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let mut url: url::Url = url.parse()?;
    let host = url.host_str().ok_or("the host")?;
    let database = format!("{host}:{}", url.port().ok_or("the port")?);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    url.set_host(Some("127.0.0.1"))?;
    let port = listener.local_addr()?.port();
    url.set_port(Some(port)).map_err(|()| "the port")?;
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let (database, delay) = (database.clone(), Arc::clone(&delay));
            tokio::spawn(async move {
                let server = tokio::net::TcpStream::connect(database).await?;
                let (mut requests, mut replies) = client.into_split();
                let (mut answers, mut statements) = server.into_split();
                let slowly = async {
                    let mut buffer = vec![0; 65_536];
                    loop {
                        let read = requests.read(&mut buffer).await?;
                        sleep(Duration::from_millis(delay.load(Ordering::SeqCst))).await;
                        if read == 0 {
                            return Ok(());
                        }
                        statements.write_all(&buffer[..read]).await?;
                    }
                };
                let answered = async {
                    let mut buffer = vec![0; 65_536];
                    loop {
                        let read = answers.read(&mut buffer).await?;
                        if delay.load(Ordering::SeqCst) == SWALLOWED {
                            std::future::pending::<()>().await;
                        }
                        if read == 0 {
                            return Ok::<_, std::io::Error>(());
                        }
                        replies.write_all(&buffer[..read]).await?;
                    }
                };
                tokio::select! {
                    ended = slowly => ended,
                    ended = answered => ended,
                }
            });
        }
    });
    Ok(url.into())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_owner_far_from_the_database_answers() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = pool_of(1, postgres.connection_url()).await?;
    let expiry = Timestamp::from_second(4_000_000_000)?;
    for (keeps_connection, round_trip) in [(true, 500), (false, 200)] {
        let delay = Arc::<AtomicU64>::default();
        let url = slow_link(postgres.connection_url(), Arc::clone(&delay)).await?;
        let far = pool_of(1, &url).await?;
        let store = postgres_store(&far).await?;
        let mut answers = store.answers(share(keeps_connection));
        store.answer(&mut answers, &[], &[]).await?;
        delay.store(round_trip, Ordering::SeqCst);
        for _ in 0..5 {
            let claim = challenged(&pool, expiry).await?;
            store
                .answer(&mut answers, std::slice::from_ref(&claim), &[])
                .await?;
            assert_eq!(is_challenged(&pool, &claim).await?, Some(false));
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_kept_connection_that_stays_silent_costs_no_round() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = pool_of(1, postgres.connection_url()).await?;
    let delay = Arc::<AtomicU64>::default();
    let url = slow_link(postgres.connection_url(), Arc::clone(&delay)).await?;
    let store = postgres_store(&pool_of(2, &url).await?).await?;
    let mut answers = store.answers(share(true));
    store.answer(&mut answers, &[], &[]).await?;
    let claim = challenged(&pool, Timestamp::from_second(4_000_000_000)?).await?;
    let claims = std::slice::from_ref(&claim);

    delay.store(Duration::from_hours(1).as_secs() * 1_000, Ordering::SeqCst);
    let (answered, ()) = tokio::join!(store.answer(&mut answers, claims, &[]), async {
        sleep(Duration::from_millis(100)).await;
        delay.store(0, Ordering::SeqCst);
    });

    answered?;
    assert_eq!(is_challenged(&pool, &claim).await?, Some(false));
    Ok(())
}

/// Answers again until it works, like the task does, and returns the number of rounds.
async fn rounds(
    store: &PostgresSessionStore,
    answers: &mut <PostgresSessionStore as SessionStore>::Answers,
    claim: &Claim,
) -> Result<usize, TestError> {
    for round in 1..=4 {
        let answered = store.answer(answers, std::slice::from_ref(claim), &[]);
        if answered.await.is_ok() {
            return Ok(round);
        }
    }
    Err("no round answered".into())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_answer_keeps_its_place_before_later_queries() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let other = pool_of(1, postgres.connection_url()).await?;
    let claim = challenged(&other, Timestamp::from_second(4_000_000_000)?).await?;
    let pool = pool_of(1, postgres.connection_url()).await?;
    let store = postgres_store(&pool).await?;
    let mut answers = store.answers(share(true));
    let first = pool.acquire().await?;

    let later = tokio::spawn({
        let pool = pool.clone();
        async move {
            sleep(Duration::from_millis(500)).await;
            let connection = pool.acquire().await;
            sleep(Duration::from_mins(1)).await;
            drop(connection);
        }
    });

    let (answered, ()) = tokio::join!(rounds(&store, &mut answers, &claim), async {
        sleep(Duration::from_millis(1_500)).await;
        drop(first);
    });

    assert_eq!(answered?, 2);
    assert_eq!(is_challenged(&other, &claim).await?, Some(false));
    later.abort();
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_place_with_a_dead_connection_costs_one_round() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = pool_of(1, postgres.connection_url()).await?;
    let claim = challenged(&pool, Timestamp::from_second(4_000_000_000)?).await?;
    let delay = Arc::<AtomicU64>::default();
    let url = slow_link(postgres.connection_url(), Arc::clone(&delay)).await?;
    let far = pool_of(2, &url).await?;
    let store = postgres_store(&far).await?;
    let mut answers = store.answers(share(false));

    eventually("the connection is back in the pool", || async {
        Ok(far.num_idle() == far.size() as usize)
    })
    .await?;
    delay.store(Duration::from_hours(1).as_secs() * 1_000, Ordering::SeqCst);
    let (answered, ()) = tokio::join!(rounds(&store, &mut answers, &claim), async {
        sleep(Duration::from_millis(900)).await;
        delay.store(0, Ordering::SeqCst);
    });

    assert_eq!(answered?, 2);
    let free = async { tokio::try_join!(far.acquire(), far.acquire()) };
    tokio::time::timeout(Duration::from_secs(5), free).await??;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_connection_that_takes_longer_than_a_round_to_open_answers() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = pool_of(1, postgres.connection_url()).await?;
    let claim = challenged(&pool, Timestamp::from_second(4_000_000_000)?).await?;
    let delay = Arc::<AtomicU64>::default();
    let url = slow_link(postgres.connection_url(), Arc::clone(&delay)).await?;
    let far = PgPoolOptions::new().max_connections(3).connect_lazy(&url)?;
    let store = postgres_store(&pool_of(1, &url).await?).await?;
    let store = PostgresSessionStore::new(far, store.keys().clone());
    let mut answers = store.answers(share(true));

    delay.store(300, Ordering::SeqCst);

    assert_eq!(rounds(&store, &mut answers, &claim).await?, 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn answers_that_take_too_long_do_not_log_the_owner() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let delay = Arc::<AtomicU64>::default();
    let url = slow_link(postgres.connection_url(), Arc::clone(&delay)).await?;
    let options: PgConnectOptions = url.parse()?;
    let options = options.log_slow_statements("WARN".parse()?, Duration::from_millis(200));
    let logs = CapturedLogs::default();
    let writer = logs.clone();
    let _guard = baukit_test::capture_default(
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish(),
    );
    for keeps_connection in [true, false] {
        delay.store(0, Ordering::SeqCst);
        let pool = PgPoolOptions::new().max_connections(2);
        let pool = pool.connect_with(options.clone()).await?;
        let store = postgres_store(&pool).await?;
        let mut answers = store.answers(share(keeps_connection));
        store.answer(&mut answers, &[], &[]).await?;
        let claim = challenged(&pool, Timestamp::from_second(4_000_000_000)?).await?;
        let claims = std::slice::from_ref(&claim);
        for round_trip in [250, 700] {
            delay.store(round_trip, Ordering::SeqCst);
            let answered = store.answer(&mut answers, claims, claims).await;
            assert!(answered.is_ok() || round_trip == 700);
        }
        delay.store(250, Ordering::SeqCst);
        sqlx::query("SELECT 'logged'").execute(&pool).await?;

        let logs = logs.text()?;
        assert!(logs.contains("SELECT 'logged'"), "{logs}");
        assert!(logs.contains("set_config('synchronous_commit'"), "{logs}");
        let owner: String = claim.owner.iter().map(|b| format!("{b:02x}")).collect();
        for secret in [claim.id.to_string(), claim.id.simple().to_string(), owner] {
            assert!(!logs.contains(&secret), "{logs}");
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_answer_leaves_no_setting_on_a_borrowed_connection() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = pool_of(1, postgres.connection_url()).await?;
    let store = postgres_store(&pool).await?;
    let settings = "SELECT concat(pg_backend_pid(), ' ', current_setting('synchronous_commit'))";
    let before: String = sqlx::query_scalar(settings).fetch_one(&pool).await?;

    let mut answers = store.answers(share(false));
    store.answer(&mut answers, &[], &[]).await?;

    let after: String = sqlx::query_scalar(settings).fetch_one(&pool).await?;
    assert_eq!(after, before);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_answer_does_not_wait_for_a_replica() -> TestResult {
    let migrations = migrations()?;
    // The server waits for a replica that does not exist.
    let postgres = baukit_test::PostgresTestOptions::new()
        .with_own_container()
        .with_migrations(migrations.path())
        .start()
        .await?;
    let pool = pool_of(CONNECTIONS, postgres.connection_url()).await?;
    let store = postgres_store(&pool).await?;
    let expiry = Timestamp::from_second(4_000_000_000)?;
    let open = [challenged(&pool, expiry).await?];
    let released = [challenged(&pool, expiry).await?];
    sqlx::query("ALTER SYSTEM SET synchronous_standby_names = 'nobody'")
        .execute(&pool)
        .await?;
    sqlx::query("SELECT pg_reload_conf()")
        .execute(&pool)
        .await?;
    eventually("the server has the setting", || async {
        let names = "SELECT current_setting('synchronous_standby_names')";
        let names: String = sqlx::query_scalar(names).fetch_one(&pool).await?;
        Ok(names == "nobody")
    })
    .await?;
    let waits = tokio::time::timeout(Duration::from_secs(1), challenged(&pool, expiry)).await;
    assert!(waits.is_err(), "other commits wait for it");

    let mut answers = store.answers(share(true));
    let deleted = store.answer(&mut answers, &open, &released).await?;

    assert_eq!(deleted, [released[0].id]);
    assert_eq!(is_challenged(&pool, &open[0]).await?, Some(false));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_kept_connection_that_the_server_closed_does_not_delay_the_answer() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = pool_of(1, postgres.connection_url()).await?;
    let store = postgres_store(&pool).await?;
    let claim = [challenged(&pool, Timestamp::from_second(4_000_000_000)?).await?];
    let mut answers = store.answers(share(true));
    store.answer(&mut answers, &claim, &[]).await?;
    assert!(
        pool.try_acquire().is_none(),
        "the task keeps its connection"
    );
    let other = pool_of(1, postgres.connection_url()).await?;
    let closed: i64 = sqlx::query_scalar(
        "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity
         WHERE pid <> pg_backend_pid() AND datname = current_database()
             AND backend_type = 'client backend'",
    )
    .fetch_one(&other)
    .await?;
    assert_eq!(closed, 1);

    store.answer(&mut answers, &claim, &[]).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_connection_that_never_answers_leaves_the_pool() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = pool_of(1, postgres.connection_url()).await?;
    let store = postgres_store(&pool).await?;
    let claim = challenged(&pool, Timestamp::from_second(4_000_000_000)?).await?;
    let gate = stall_commits(postgres.connection_url(), AT_ANSWER).await?;
    let backends = Arc::new(Semaphore::new(1));
    let backend = Arc::new(Arc::clone(&backends).acquire_owned().await?);

    let access = SessionAccess::Presented(claim.id);
    let mut transaction = store.begin_bounded(&access, backend, PATIENCE).await?;
    transaction.mark_presented(claim.id).await?;
    let other = pool_of(1, postgres.connection_url()).await?;
    let waits = eventually("the commit waits", || async {
        Ok(waiting_in(&other).await? == 1)
    });
    tokio::select! {
        biased;
        waits = waits => waits?,
        _ = transaction.commit() => return Err("the commit ended".into()),
    }

    sqlx::query("SELECT 1").execute(&pool).await?;
    sleep(Duration::from_millis(500)).await;
    assert_eq!(waiting_in(&other).await?, 1);
    assert_eq!(backends.available_permits(), 0);
    drop(gate);
    eventually("the database is done with the connection", || async {
        Ok(backends.available_permits() == 1)
    })
    .await
}
