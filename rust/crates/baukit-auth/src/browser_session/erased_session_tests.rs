//! What a browser learns after the erasure of its profile, and what nobody else learns.

use super::{
    super::super::{erase_profile_browser_sessions, store::purges},
    *,
};

const ERASED: &str = "profile_erased";
const EXPIRED: &str = "session_expired";

/// All that a refused refresh tells its sender, without the random request id.
#[derive(Debug, PartialEq)]
struct Refusal {
    status: StatusCode,
    challenge: Option<String>,
    cookie: Option<String>,
    error: Value,
}

impl Refusal {
    fn code(&self) -> &str {
        self.error["code"].as_str().unwrap_or_default()
    }
}

impl Sessions {
    async fn refused(&self, cookie: &str) -> Result<Refusal, TestError> {
        let response = send(&self.app, request("refresh", Some(cookie), None)?).await?;
        let status = response.status();
        let challenge = response.headers().get("www-authenticate");
        let challenge = challenge.map(|value| format!("{value:?}"));
        let cookie = set_cookie(&response);
        let mut error = json(response).await?["error"].take();
        let request_id = error
            .as_object_mut()
            .and_then(|error| error.remove("requestId"));
        assert!(request_id.is_some());
        Ok(Refusal {
            status,
            challenge,
            cookie,
            error,
        })
    }

    async fn code(&self, cookie: &str) -> Result<String, TestError> {
        Ok(self.refused(cookie).await?.code().to_owned())
    }

    async fn rotated(&self, cookie: &str) -> Result<String, TestError> {
        let (status, successor) = self.refresh(cookie).await?;
        assert_eq!(status, StatusCode::OK);
        successor.ok_or_else(|| "the refresh rotates".into())
    }

    async fn erase_profile(&self, subject: &str) -> TestResult {
        let mut transaction = self.pool.begin().await?;
        erase_profile_browser_sessions(&mut *transaction, subject).await?;
        transaction.commit().await?;
        Ok(())
    }

    async fn kept(&self) -> Result<i64, TestError> {
        let count = sqlx::query_scalar("SELECT count(*) FROM baukit_auth_erased_sessions");
        Ok(count.fetch_one(&self.pool).await?)
    }
}

/// A cookie with the id of `known` and the secret of `own`.
fn with_foreign_id(known: &str, own: &str) -> Result<String, TestError> {
    let (id, _) = known.split_once('.').ok_or("no secret")?;
    let (_, secret) = own.split_once('.').ok_or("no secret")?;
    Ok(format!("{id}.{secret}"))
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn only_the_browsers_of_an_erased_profile_learn_of_the_erasure() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::on(postgres.connection_url()).await?;
    let other = sessions.sign_in(OTHER_SUBJECT).await?;
    let gone = sessions.sign_in(OTHER_SUBJECT).await?;
    sessions.call("logout", Some(&gone), None).await?;
    let phone = sessions.sign_in(QUOTED_SUBJECT).await?;
    let replaced = sessions.sign_in(QUOTED_SUBJECT).await?;
    let used = sessions.rotated(&replaced).await?;
    let newest = sessions.rotated(&used).await?;

    sessions.erase_profile(QUOTED_SUBJECT).await?;

    assert_eq!(sessions.rows_of(QUOTED_SUBJECT).await?, 0);
    for cookie in [&phone, &phone, &used, &newest] {
        let refusal = sessions.refused(cookie).await?;
        assert_eq!(refusal.status, StatusCode::UNAUTHORIZED);
        assert_eq!(refusal.code(), ERASED);
        assert_eq!(refusal.cookie, None);
    }
    let unknown = sessions.refused(&gone).await?;
    assert_eq!(unknown.code(), EXPIRED);
    assert!(unknown.challenge.is_some());
    let guessed = with_foreign_id(&phone, &other)?;
    for cookie in [&guessed, &replaced] {
        assert_eq!(sessions.refused(cookie).await?, unknown);
    }
    let (_, cleared) = sessions.call("logout", Some(&guessed), None).await?;
    assert!(cleared.is_some());
    assert_eq!(sessions.code(&phone).await?, ERASED);
    assert_eq!(sessions.refresh(&other).await?.0, StatusCode::OK);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_sign_out_or_a_sign_in_forgets_the_erased_session() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::on(postgres.connection_url()).await?;
    let signs_out = sessions.sign_in(QUOTED_SUBJECT).await?;
    let first = sessions.sign_in(QUOTED_SUBJECT).await?;
    let signs_in = sessions.rotated(&first).await?;
    sessions.erase_profile(QUOTED_SUBJECT).await?;

    let (status, _) = sessions.call("logout", Some(&signs_out), None).await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, next) = sessions.login(QUOTED_SUBJECT, Some(&signs_in)).await?;
    assert_eq!(status, StatusCode::OK);

    for cookie in [&signs_out, &first, &signs_in] {
        assert_eq!(sessions.code(cookie).await?, EXPIRED);
    }
    assert_eq!(sessions.kept().await?, 0);
    let next = next.ok_or("the login set no cookie")?;
    assert_eq!(sessions.refresh(&next).await?.0, StatusCode::OK);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn no_browser_hears_of_an_erasure_that_rolled_back_or_of_a_sign_out_everywhere() -> TestResult
{
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::on(postgres.connection_url()).await?;
    let cookie = sessions.sign_in(QUOTED_SUBJECT).await?;
    let mut transaction = sessions.pool.begin().await?;
    erase_profile_browser_sessions(&mut *transaction, QUOTED_SUBJECT).await?;
    transaction.rollback().await?;
    let cookie = sessions.rotated(&cookie).await?;

    erase_subject_browser_sessions(&sessions.pool, QUOTED_SUBJECT).await?;

    assert_eq!(sessions.code(&cookie).await?, EXPIRED);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn refreshes_that_race_the_erasure_learn_of_it() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::on(postgres.connection_url()).await?;
    let laptop = sessions.sign_in(QUOTED_SUBJECT).await?;
    let phone = sessions.sign_in(QUOTED_SUBJECT).await?;
    sessions.idp.hold();
    let running = sessions.start_refresh(&laptop);
    sessions.idp.holds(1).await?;
    let eraser = sessions.clone();
    let erasure = tokio::spawn(async move { eraser.erase_profile(QUOTED_SUBJECT).await });
    sessions.lock_waiters(1).await?;
    let asks = sessions.clone();
    let queued = tokio::spawn(async move { asks.code(&phone).await });
    sessions.lock_waiters(2).await?;
    sessions.idp.release();

    let (status, successor) = running.await??;
    assert_eq!(status, StatusCode::OK);
    erasure.await??;
    assert_eq!(queued.await??, ERASED);
    let successor = successor.ok_or("the refresh rotates")?;
    assert_eq!(sessions.code(&successor).await?, ERASED);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erased_session_is_kept_until_the_first_end_of_its_session() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let sessions = Sessions::on(postgres.connection_url()).await?;
    for (idle, absolute) in [(1, 2), (2, 1)] {
        let first = sessions.sign_in(QUOTED_SUBJECT).await?;
        sessions.rotated(&first).await?;
        sqlx::query(
            "UPDATE baukit_auth_browser_sessions
             SET idle_expires_at = date_trunc('day', now()) + $1 * INTERVAL '1 day',
                 absolute_expires_at = date_trunc('day', now()) + $2 * INTERVAL '1 day'",
        )
        .bind(idle)
        .bind(absolute)
        .execute(&sessions.pool)
        .await?;

        sessions.erase_profile(QUOTED_SUBJECT).await?;
    }

    let at_the_first_end: Vec<bool> = sqlx::query_scalar(
        "SELECT expires_at = date_trunc('day', now()) + INTERVAL '1 day'
         FROM baukit_auth_erased_sessions",
    )
    .fetch_all(&sessions.pool)
    .await?;
    assert_eq!(at_the_first_end, [true; 4]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_purge_deletes_an_erased_session_once_its_cookie_expired() -> TestResult {
    let migrations = migrations()?;
    let postgres = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = PgPool::connect(postgres.connection_url()).await?;
    sqlx::query(
        "INSERT INTO baukit_auth_erased_sessions (id, family_id, secret_hash, expires_at)
         SELECT gen_random_uuid(), gen_random_uuid(), decode(repeat('00', 32), 'hex'),
                now() + days * INTERVAL '1 day'
         FROM unnest(ARRAY[-2, -1, 1]) AS days",
    )
    .execute(&pool)
    .await?;
    let purges = purges(&pool);
    let purge = purges
        .as_slice()
        .iter()
        .find(|purge| purge.table() == "baukit_auth_erased_sessions")
        .ok_or("no purge")?;

    let batch = purge.batch(Timestamp::now()).await?;

    assert_eq!((batch.deleted, batch.more), (2, false));
    let left: bool = sqlx::query_scalar(
        "SELECT count(*) = 1 AND bool_and(expires_at > now()) FROM baukit_auth_erased_sessions",
    )
    .fetch_one(&pool)
    .await?;
    assert!(left);
    Ok(())
}

#[tokio::test]
async fn an_erased_session_is_forgotten_when_its_cookie_expires() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let cookie = signed_in(&harness).await?;
    harness.store.erase_profiles().await?;
    assert_eq!(
        refreshed(&harness, &cookie).await?.body["error"]["code"],
        ERASED
    );

    harness.clock.advance(SignedDuration::from_hours(24 * 366));

    assert_eq!(
        refreshed(&harness, &cookie).await?.body["error"]["code"],
        EXPIRED
    );
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_refresh_that_could_not_store_its_token_before_the_erasure_learns_of_it() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let cookie = signed_in(&harness).await?;
    harness.store.failing_commits.store(1, Ordering::SeqCst);
    let erasure = async {
        while harness.store.failing_commits.load(Ordering::SeqCst) > 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        harness.store.erase_profiles().await
    };

    let (refused, erased) = tokio::join!(refreshed(&harness, &cookie), erasure);

    erased?;
    let refused = refused?;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert_eq!(refused.body["error"]["code"], ERASED);
    assert_eq!(harness.idp.revoked(), ["refresh-1"]);
    Ok(())
}
