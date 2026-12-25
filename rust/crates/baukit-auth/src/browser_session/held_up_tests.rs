//! What a request with an old cookie finds that was held up while the browser used a newer one.

use super::{
    super::erasure::waiting_in,
    late_store::{eventually, pool_of},
    *,
};

/// Lets time pass on the clocks of the instances. The first one shares its with the database.
fn pass(sites: &[&Site<MemoryStore>], seconds: i64) {
    for site in sites {
        site.clock.advance(SignedDuration::from_secs(seconds));
    }
}

/// Two requests with the cookie `old` at once. The first one rotates, and the other one has seen
/// that it does and waits.
struct Race {
    site: Site<MemoryStore>,
    peer: Site<MemoryStore>,
    old: String,
    newer: String,
    waiting: Refreshing,
}

impl Race {
    async fn with_a_new_session() -> Result<Self, TestError> {
        let site = Site::in_memory().await?;
        let old = site.sign_in(None).await?;
        Self::on(site, old).await
    }

    /// The response to a refresh got lost, so the cookie `old` fetches the unused head.
    async fn with_a_lost_response() -> Result<Self, TestError> {
        let site = Site::in_memory().await?;
        let old = site.sign_in(None).await?;
        assert_eq!(site.refresh(&old).await?.0, StatusCode::OK);
        site.wait(30).await?;
        Self::on(site, old).await
    }

    async fn on(site: Site<MemoryStore>, old: String) -> Result<Self, TestError> {
        let peer = site.peer(0)?;
        let database = site.store.rows.lock().await;
        let owner = site.start_refresh(&old);
        sleep(Duration::from_millis(1)).await;
        let waiting = peer.start_refresh(&old);
        sleep(Duration::from_millis(10)).await;
        drop(database);
        let (status, newer) = owner.await??;
        assert_eq!(status, StatusCode::OK);
        assert_ne!(newer, old);
        assert!(!waiting.is_finished());
        Ok(Self {
            site,
            peer,
            old,
            newer,
            waiting,
        })
    }

    async fn use_the_newer_cookie(&self) -> Result<String, TestError> {
        pass(&[&self.site, &self.peer], 1);
        let (status, newest) = self.site.refresh(&self.newer).await?;
        assert_eq!(status, StatusCode::OK);
        assert!(!self.waiting.is_finished());
        Ok(newest)
    }
}

#[tokio::test(start_paused = true)]
async fn a_newer_cookie_used_while_a_request_waits_is_no_reuse() -> TestResult {
    for race in [
        Race::with_a_new_session().await?,
        Race::with_a_lost_response().await?,
    ] {
        let newest = race.use_the_newer_cookie().await?;

        let (status, kept) = race.waiting.await??;

        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(kept, race.old, "the answer touches no cookie");
        assert!(race.site.idp.is_live(0));
        assert_eq!(race.site.refresh(&newest).await?.0, StatusCode::OK);
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_request_that_waited_shares_a_newer_cookie_that_nobody_used() -> TestResult {
    let race = Race::with_a_new_session().await?;

    let (status, kept) = race.waiting.await??;

    assert_eq!((status, kept), (StatusCode::OK, race.old));
    assert_eq!(race.site.refresh(&race.newer).await?.0, StatusCode::OK);
    Ok(())
}

/// A refresh on another instance that waits for a connection, so it has not looked at its session.
struct Queued {
    peer: Site<MemoryStore>,
    refreshing: Refreshing,
    connections: tokio::sync::OwnedSemaphorePermit,
}

impl Queued {
    async fn start(site: &Site<MemoryStore>, cookie: &str) -> Result<Self, TestError> {
        let peer = site.peer(0)?;
        let connections = Arc::clone(&peer.store.connections)
            .acquire_many_owned(CONNECTIONS)
            .await?;
        let refreshing = peer.start_refresh(cookie);
        sleep(Duration::from_millis(10)).await;
        assert!(!refreshing.is_finished());
        Ok(Self {
            peer,
            refreshing,
            connections,
        })
    }

    async fn answer(self) -> Result<StatusCode, TestError> {
        drop(self.connections);
        Ok(self.refreshing.await??.0)
    }
}

#[tokio::test(start_paused = true)]
async fn a_request_that_waited_for_a_connection_while_a_newer_cookie_was_used_is_no_reuse()
-> TestResult {
    let site = Site::in_memory().await?;
    let old = site.sign_in(None).await?;
    let queued = Queued::start(&site, &old).await?;
    let (_, newer) = site.refresh(&old).await?;
    pass(&[&site, &queued.peer], 1);
    let (_, newest) = site.refresh(&newer).await?;
    pass(&[&site, &queued.peer], 60);

    assert_eq!(queued.answer().await?, StatusCode::SERVICE_UNAVAILABLE);

    assert!(site.idp.is_live(0));
    let (status, newest) = site.refresh(&newest).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(site.refresh(&old).await?.0, StatusCode::UNAUTHORIZED);
    assert_eq!(site.refresh(&newest).await?.0, StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn an_old_cookie_that_arrives_after_the_newer_one_was_used_ends_the_session_however_long_it_waits()
-> TestResult {
    let site = Site::in_memory().await?;
    let old = site.sign_in(None).await?;
    let (_, newer) = site.refresh(&old).await?;
    site.wait(1).await?;
    let (_, newest) = site.refresh(&newer).await?;
    let stolen = Queued::start(&site, &old).await?;
    pass(&[&site, &stolen.peer], 60);

    assert_eq!(stolen.answer().await?, StatusCode::UNAUTHORIZED);

    assert_eq!(site.refresh(&newest).await?.0, StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_request_that_waited_until_the_lost_response_cap_passed_ends_nothing() -> TestResult {
    let site = Site::in_memory().await?;
    let old = site.sign_in(None).await?;
    let (_, unused) = site.refresh(&old).await?;
    site.wait(299).await?;
    let queued = Queued::start(&site, &old).await?;
    pass(&[&site, &queued.peer], 2);

    assert_eq!(queued.answer().await?, StatusCode::SERVICE_UNAVAILABLE);

    assert_eq!(site.refresh(&old).await?.0, StatusCode::UNAUTHORIZED);
    assert_eq!(site.refresh(&unused).await?.0, StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn an_old_cookie_that_comes_again_after_it_waited_ends_the_session() -> TestResult {
    let race = Race::with_a_new_session().await?;
    let newest = race.use_the_newer_cookie().await?;
    assert_eq!(race.waiting.await??.0, StatusCode::SERVICE_UNAVAILABLE);

    let stolen = race.site.refresh(&race.old).await?;

    assert_eq!(stolen.0, StatusCode::UNAUTHORIZED);
    assert!(race.site.idp.revoked("0-2"));
    let status = race.site.refresh(&newest).await?.0;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn an_old_cookie_that_first_arrives_while_another_request_waits_ends_the_session()
-> TestResult {
    let race = Race::with_a_new_session().await?;
    let newest = race.use_the_newer_cookie().await?;

    let stolen = race.site.refresh(&race.old).await?;

    assert_eq!(stolen.0, StatusCode::UNAUTHORIZED);
    assert_eq!(race.waiting.await??.0, StatusCode::UNAUTHORIZED);
    let status = race.site.refresh(&newest).await?.0;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    Ok(())
}

/// Another instance whose pool has two connections.
async fn narrow_peer(
    site: &Site<PostgresSessionStore>,
    url: &str,
) -> Result<(Site<PostgresSessionStore>, sqlx::PgPool), TestError> {
    let narrow = pool_of(2, url).await?;
    let clock = clock_at(Timestamp::now(), true);
    let peer = Site::new(postgres_store(&narrow).await?, Arc::clone(&site.idp), clock)?;
    Ok((peer, narrow))
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_request_that_waits_on_postgres_survives_the_use_of_the_newer_cookie() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = sqlx::PgPool::connect(postgres.connection_url()).await?;
    let site = on_postgres(&pool).await?;
    let (busy, narrow) = narrow_peer(&site, postgres.connection_url()).await?;
    for _ in 0..20 {
        let old = site.sign_in(None).await?;
        fail_postgres_commits(&pool, 1).await?;
        let owner = site.start_rotation(&old).await;
        let waiting = busy.start_refresh(&old);
        eventually("the request waits for the rotation", || async {
            Ok(waiting_in(&pool).await? == 1)
        })
        .await?;
        site.idp.released.notify_one();
        let connections = tokio::try_join!(narrow.acquire(), narrow.acquire())?;
        let (status, newer) = owner.await??;
        assert_eq!(status, StatusCode::OK);

        let (status, newest) = site.refresh(&newer).await?;

        assert_eq!(status, StatusCode::OK);
        drop(connections);
        let (status, kept) = waiting.await??;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(kept, old);
        assert_eq!(site.refresh(&newest).await?.0, StatusCode::OK);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_request_that_waits_for_a_postgres_connection_is_judged_by_its_arrival() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = sqlx::PgPool::connect(postgres.connection_url()).await?;
    let site = on_postgres(&pool).await?;
    let (busy, narrow) = narrow_peer(&site, postgres.connection_url()).await?;
    let old = site.sign_in(None).await?;
    let all = async || tokio::try_join!(narrow.acquire(), narrow.acquire());

    let connections = all().await?;
    let sent_before = busy.start_refresh(&old);
    busy.pending.running(1).await;
    let (_, newer) = site.refresh(&old).await?;
    let (_, newest) = site.refresh(&newer).await?;
    drop(connections);
    assert_eq!(sent_before.await??.0, StatusCode::SERVICE_UNAVAILABLE);
    let (status, head) = site.refresh(&newest).await?;
    assert_eq!(status, StatusCode::OK);

    assert_eq!(site.refresh(&head).await?.0, StatusCode::OK);
    sqlx::raw_sql(
        "UPDATE baukit_auth_browser_sessions
             SET created_at = created_at - interval '1 minute',
                 last_used_at = last_used_at - interval '1 minute'",
    )
    .execute(&pool)
    .await?;
    busy.pending.clone().stored().await;
    let connections = all().await?;
    let sent_after = busy.start_refresh(&newest);
    busy.pending.running(1).await;
    drop(connections);
    assert_eq!(sent_after.await??.0, StatusCode::UNAUTHORIZED);
    Ok(())
}
