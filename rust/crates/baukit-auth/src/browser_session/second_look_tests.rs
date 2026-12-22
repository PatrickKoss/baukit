//! What a request finds when it looks at its session again, after it waited for another one.

use super::*;

/// Between the polls of a request that waits.
const POLL: Duration = Duration::from_millis(25);

/// Two requests with the cookie `old` at once. The first one rotates, and the other one has seen
/// that it does and waits.
struct Race {
    site: Site<MemoryStore>,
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
            old,
            newer,
            waiting,
        })
    }

    async fn use_the_newer_cookie(&self) -> Result<String, TestError> {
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

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn requests_that_wait_on_postgres_survive_the_use_of_the_newer_cookie() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = sqlx::PgPool::connect(postgres.connection_url()).await?;
    let site = on_postgres(&pool).await?;
    let mut gave_way = 0;
    for _ in 0..20 {
        let old = site.sign_in(None).await?;
        fail_postgres_commits(&pool, 1).await?;
        let owner = site.start_refresh(&old);
        sleep(POLL).await;
        let waiting = [site.start_refresh(&old), site.start_refresh(&old)];
        let (status, newer) = owner.await??;
        assert_eq!(status, StatusCode::OK);

        let (status, newest) = site.refresh(&newer).await?;

        assert_eq!(status, StatusCode::OK);
        for waiting in waiting {
            let (status, kept) = waiting.await??;
            assert_ne!(status, StatusCode::UNAUTHORIZED);
            assert_eq!(kept, old);
            gave_way += usize::from(status == StatusCode::SERVICE_UNAVAILABLE);
        }
        assert_eq!(site.refresh(&newest).await?.0, StatusCode::OK);
    }
    assert!(gave_way > 0, "no request waited while the cookie was used");
    Ok(())
}
