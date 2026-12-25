use sqlx::PgPool;

use super::{
    super::ring_tests::{migrations, postgres_store},
    *,
};

/// Longer than the 10 second grace window.
const PAST_GRACE: SignedDuration = SignedDuration::from_secs(11);

async fn stored_refresh_tokens(harness: &Harness) -> Result<Vec<String>, TestError> {
    let mut tokens = Vec::new();
    for row in harness.store.snapshot().await.values() {
        if row.rotated_to.is_none() && row.revoked_at.is_none() {
            tokens.push(opened(&harness.store.keys, row, REFRESH_TOKEN_FIELD).await?);
        }
    }
    Ok(tokens)
}

#[tokio::test(start_paused = true)]
async fn dropped_refresh_request_still_stores_the_rotated_token() -> TestResult {
    let idp = FakeIdp {
        refresh_delay: Some(Duration::from_millis(50)),
        ..FakeIdp::default()
    };
    let harness = harness(idp).await?;
    let first = signed_in(&harness).await?;
    let dropped =
        tokio::time::timeout(Duration::from_millis(10), refreshed(&harness, &first)).await;
    assert!(dropped.is_err(), "the request should still be in flight");
    while harness.idp.refresh_count() == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(stored_refresh_tokens(&harness).await?, ["refresh-1"]);
    let replay = refreshed(&harness, &first).await?;
    assert_eq!(replay.status, StatusCode::OK);
    assert_eq!(replay.body["accessToken"], "access-1");
    Ok(())
}

#[tokio::test]
async fn failed_commit_after_rotation_retries_with_the_new_token() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    harness.store.failing_commits.store(1, Ordering::SeqCst);
    let refreshed = refreshed(&harness, &first).await?;
    assert_eq!(refreshed.status, StatusCode::OK);
    assert_eq!(refreshed.body["accessToken"], "access-1");
    assert_eq!(stored_refresh_tokens(&harness).await?, ["refresh-1"]);
    assert_eq!(harness.idp.refresh_count(), 1);
    Ok(())
}

#[tokio::test]
async fn refresh_response_carries_relative_expiry() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    let refreshed = refreshed(&harness, &first).await?;
    assert_eq!(refreshed.body["expiresIn"], ACCESS_LIFETIME.as_secs());
    harness.clock.advance(SignedDuration::from_secs(4));
    let replay = super::refreshed(&harness, &first).await?;
    assert_eq!(replay.body["expiresIn"], ACCESS_LIFETIME.as_secs() - 4);
    Ok(())
}

#[tokio::test]
async fn a_browser_without_the_new_cookie_refreshes_before_the_cap() -> TestResult {
    let harness = harness(FakeIdp {
        access_lifetime: Some(Duration::from_secs(900)),
        ..FakeIdp::default()
    })
    .await?;
    let first = signed_in(&harness).await?;
    let lost = refreshed(&harness, &first).await?;
    assert_eq!(lost.body["expiresIn"], 900);
    harness.clock.advance(SignedDuration::from_secs(4));

    let in_grace = refreshed(&harness, &first).await?;

    assert_eq!(in_grace.body["expiresIn"], 296);
    assert_eq!(
        in_grace.body["expiresAt"],
        harness.clock.now().as_millisecond() + 296_000
    );
    harness.clock.advance(SignedDuration::from_secs(296));
    rotated_cookie(&harness, &first).await?;
    Ok(())
}

#[tokio::test]
async fn exchange_ends_the_previous_cookie_family() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    let response = send(
        &harness.app,
        request("exchange", Some(&first), Some(&exchange_body()))?,
    )
    .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let rows = harness.store.snapshot().await;
    assert_eq!(
        rows.values().filter(|row| row.revoked_at.is_none()).count(),
        1
    );
    assert_eq!(
        refreshed(&harness, &first).await?.status,
        StatusCode::UNAUTHORIZED
    );
    Ok(())
}

#[tokio::test]
async fn refresh_stores_the_new_token_while_the_id_token_cannot_be_verified() -> TestResult {
    for refresh_id_token in [UNREACHABLE_KEY_SET, UNPUBLISHED_KEY] {
        let harness = harness(FakeIdp {
            refresh_id_token: Some(refresh_id_token.to_owned()),
            ..FakeIdp::default()
        })
        .await?;
        let first = signed_in(&harness).await?;
        rotated_cookie(&harness, &first).await?;
        assert_eq!(stored_refresh_tokens(&harness).await?, ["refresh-1"]);
        let recovered = harness.reissued(&first).await?;
        let last = rotated_cookie(&harness, &recovered).await?;
        assert_eq!(stored_refresh_tokens(&harness).await?, ["refresh-3"]);
        assert!(harness.idp.revoked().is_empty());

        let response = send(&harness.app, request("logout", Some(&last), None)?).await?;
        assert_eq!(
            json(response).await?["endSessionUrl"],
            format!("https://idp.example/logout?hint=id:{SUBJECT}")
        );
    }
    Ok(())
}

#[tokio::test]
async fn refresh_rejects_an_id_token_of_another_subject() -> TestResult {
    let harness = harness(FakeIdp {
        refresh_id_token: Some("id:another-user".to_owned()),
        ..FakeIdp::default()
    })
    .await?;
    let first = signed_in(&harness).await?;
    assert_eq!(
        refreshed(&harness, &first).await?.status,
        StatusCode::BAD_GATEWAY
    );
    assert_eq!(stored_refresh_tokens(&harness).await?, ["refresh-0"]);
    Ok(())
}

#[tokio::test]
async fn logout_with_a_replaced_cookie_revokes_the_live_family() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    let second = rotated_cookie(&harness, &first).await?;
    let third = rotated_cookie(&harness, &second).await?;
    harness.clock.advance(PAST_GRACE);
    harness.assert_reused_logout(&first).await?;
    assert_eq!(harness.idp.revoked(), ["refresh-2"]);
    assert_eq!(
        refreshed(&harness, &third).await?.status,
        StatusCode::UNAUTHORIZED
    );
    Ok(())
}

#[tokio::test]
async fn logout_after_a_lost_refresh_response_ends_the_family() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    let lost = rotated_cookie(&harness, &first).await?;
    harness.clock.advance(SignedDuration::from_secs(300));
    let response = send(&harness.app, request("logout", Some(&first), None)?).await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(harness.store.snapshot().await.is_empty());
    assert_eq!(harness.idp.revoked(), ["refresh-1"]);
    assert_eq!(
        refreshed(&harness, &lost).await?.status,
        StatusCode::UNAUTHORIZED
    );
    Ok(())
}

#[tokio::test]
async fn logout_past_the_lost_response_cap_revokes_the_family() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    let second = rotated_cookie(&harness, &first).await?;
    harness.clock.advance(SignedDuration::from_secs(301));
    harness.assert_reused_logout(&first).await?;
    assert_eq!(harness.idp.revoked(), ["refresh-1"]);
    assert_eq!(
        refreshed(&harness, &second).await?.status,
        StatusCode::UNAUTHORIZED
    );
    Ok(())
}

#[tokio::test]
async fn logout_inside_the_grace_window_ends_the_family() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    rotated_cookie(&harness, &first).await?;
    let response = send(&harness.app, request("logout", Some(&first), None)?).await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(harness.store.snapshot().await.is_empty());
    Ok(())
}

#[tokio::test]
async fn lost_refresh_response_is_recovered_by_the_previous_cookie() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    rotated_cookie(&harness, &first).await?;
    harness.clock.advance(SignedDuration::from_secs(30));
    let retried = refreshed(&harness, &first).await?;
    assert_eq!(retried.status, StatusCode::OK);
    assert_eq!(retried.body["accessToken"], "access-2");
    let third = cookie_pair(&retried.set_cookie.ok_or("no recovered cookie")?)?;
    assert!(harness.idp.revoked().is_empty());
    assert_eq!(refreshed(&harness, &third).await?.status, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn a_recovery_that_the_idp_refuses_ends_the_session() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    let lost = rotated_cookie(&harness, &first).await?;
    harness.clock.advance(PAST_GRACE);
    harness.idp.revoke("refresh-1").await?;

    let refused = refreshed(&harness, &first).await?;

    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert_eq!(refused.body["error"]["code"], "session_expired");
    harness.assert_family_revoked().await;
    assert_eq!(
        refreshed(&harness, &lost).await?.status,
        StatusCode::UNAUTHORIZED
    );
    Ok(())
}

#[tokio::test]
async fn previous_cookie_after_the_head_was_used_still_revokes_the_family() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    let second = rotated_cookie(&harness, &first).await?;
    rotated_cookie(&harness, &second).await?;
    harness.clock.advance(SignedDuration::from_secs(30));
    assert_eq!(
        refreshed(&harness, &first).await?.status,
        StatusCode::UNAUTHORIZED
    );
    assert!(
        harness
            .store
            .snapshot()
            .await
            .values()
            .all(|row| row.revoked_at.is_some())
    );
    Ok(())
}

impl Harness {
    /// Refreshes with `cookie` and returns the new cookie, which the browser of the test may lose.
    async fn reissued(&self, cookie: &str) -> Result<String, TestError> {
        self.clock.advance(PAST_GRACE);
        rotated_cookie(self, cookie).await
    }

    async fn assert_family_revoked(&self) {
        let rows = self.store.snapshot().await;
        assert!(rows.values().all(|row| row.revoked_at.is_some()));
        assert_eq!(self.idp.revoked().len(), 1);
    }

    /// Logs out with a replaced cookie: the caller learns nothing, and the family is revoked.
    async fn assert_reused_logout(&self, cookie: &str) -> TestResult {
        let response = send(&self.app, request("logout", Some(cookie), None)?).await?;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        let cleared = set_cookie(&response).ok_or("logout cleared no cookie")?;
        assert!(cleared.contains("Max-Age=0"), "{cleared}");
        self.assert_family_revoked().await;
        Ok(())
    }
}

#[tokio::test]
async fn two_lost_refresh_responses_in_a_row_keep_the_session() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    rotated_cookie(&harness, &first).await?;
    harness.clock.advance(SignedDuration::from_secs(6));
    assert_eq!(refreshed(&harness, &first).await?.set_cookie, None);
    harness.reissued(&first).await?;

    harness.clock.advance(SignedDuration::from_secs(7));
    let in_grace = refreshed(&harness, &first).await?;
    assert_eq!(in_grace.status, StatusCode::OK);
    assert_eq!(in_grace.body["accessToken"], "access-2");
    assert_eq!(in_grace.set_cookie, None);

    let recovered = harness.reissued(&first).await?;
    assert!(harness.idp.revoked().is_empty());
    assert_eq!(
        refreshed(&harness, &recovered).await?.status,
        StatusCode::OK
    );
    Ok(())
}

#[tokio::test]
async fn parallel_requests_after_a_lost_response_keep_the_session() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    rotated_cookie(&harness, &first).await?;
    harness.clock.advance(PAST_GRACE);
    let (one, other) = tokio::join!(refreshed(&harness, &first), refreshed(&harness, &first));
    let (one, other) = (one?, other?);
    assert_eq!((one.status, other.status), (StatusCode::OK, StatusCode::OK));
    assert_eq!(one.body["accessToken"], other.body["accessToken"]);
    assert_eq!(
        usize::from(one.set_cookie.is_some()) + usize::from(other.set_cookie.is_some()),
        1
    );
    assert_eq!(harness.idp.refresh_count(), 2);
    Ok(())
}

#[tokio::test]
async fn a_cookie_that_arrives_after_two_recoveries_works_and_ends_the_old_one() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    let late = rotated_cookie(&harness, &first).await?;
    harness.reissued(&first).await?;
    harness.reissued(&first).await?;

    let head = harness.reissued(&late).await?;

    assert_eq!(
        refreshed(&harness, &first).await?.status,
        StatusCode::UNAUTHORIZED
    );
    harness.assert_family_revoked().await;
    assert_eq!(
        refreshed(&harness, &head).await?.status,
        StatusCode::UNAUTHORIZED
    );
    Ok(())
}

#[tokio::test]
async fn a_later_cookie_served_in_the_grace_window_ends_the_old_one() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    let second = rotated_cookie(&harness, &first).await?;
    harness.reissued(&first).await?;
    let in_grace = refreshed(&harness, &second).await?;
    assert_eq!(in_grace.status, StatusCode::OK);
    assert_eq!(in_grace.set_cookie, None);

    assert_eq!(
        refreshed(&harness, &first).await?.status,
        StatusCode::UNAUTHORIZED
    );
    harness.assert_family_revoked().await;
    Ok(())
}

#[tokio::test]
async fn the_first_use_of_the_newest_cookie_ends_every_older_one() -> TestResult {
    for older in 0..3 {
        let harness = harness(FakeIdp::default()).await?;
        let first = signed_in(&harness).await?;
        let second = rotated_cookie(&harness, &first).await?;
        let third = harness.reissued(&first).await?;
        let newest = harness.reissued(&first).await?;
        rotated_cookie(&harness, &newest).await?;

        let cookies = [first, second, third];
        assert_eq!(
            refreshed(&harness, &cookies[older]).await?.status,
            StatusCode::UNAUTHORIZED,
            "cookie {older}"
        );
        harness.assert_family_revoked().await;
    }
    Ok(())
}

#[tokio::test]
async fn a_cookie_whose_commit_had_to_be_retried_counts_as_used() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    let second = rotated_cookie(&harness, &first).await?;
    harness.store.failing_commits.store(1, Ordering::SeqCst);
    rotated_cookie(&harness, &second).await?;
    assert_eq!(
        refreshed(&harness, &first).await?.status,
        StatusCode::UNAUTHORIZED
    );
    harness.assert_family_revoked().await;
    Ok(())
}

#[tokio::test]
async fn a_recovery_does_not_restart_the_lost_response_cap() -> TestResult {
    for (until_cap, status) in [(0, StatusCode::OK), (1, StatusCode::UNAUTHORIZED)] {
        let harness = harness(FakeIdp::default()).await?;
        let first = signed_in(&harness).await?;
        rotated_cookie(&harness, &first).await?;
        harness.clock.advance(SignedDuration::from_secs(200));
        rotated_cookie(&harness, &first).await?;
        harness
            .clock
            .advance(SignedDuration::from_secs(100 + until_cap));
        assert_eq!(refreshed(&harness, &first).await?.status, status);
    }
    Ok(())
}

#[tokio::test]
async fn logout_after_two_lost_refresh_responses_ends_the_family() -> TestResult {
    for since_recovery in [0, 11, 280] {
        let harness = harness(FakeIdp::default()).await?;
        let first = signed_in(&harness).await?;
        rotated_cookie(&harness, &first).await?;
        let lost = harness.reissued(&first).await?;
        harness
            .clock
            .advance(SignedDuration::from_secs(since_recovery));
        let response = send(&harness.app, request("logout", Some(&first), None)?).await?;
        assert_eq!(response.status(), StatusCode::OK, "{since_recovery}");
        assert!(harness.store.snapshot().await.is_empty());
        assert_eq!(harness.idp.revoked(), ["refresh-2"]);
        assert_eq!(
            refreshed(&harness, &lost).await?.status,
            StatusCode::UNAUTHORIZED
        );
    }
    Ok(())
}

#[tokio::test]
async fn logout_ends_a_session_that_a_copied_cookie_took_over() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let victim = signed_in(&harness).await?;
    let thief = rotated_cookie(&harness, &victim).await?;
    let thief = harness.reissued(&thief).await?;
    harness.clock.advance(PAST_GRACE);
    harness.assert_reused_logout(&victim).await?;
    assert_eq!(
        refreshed(&harness, &thief).await?.status,
        StatusCode::UNAUTHORIZED
    );
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_logout_during_a_refresh_in_another_tab_ends_the_session() -> TestResult {
    for later_refreshes in 0..3 {
        let harness = harness(FakeIdp {
            refresh_delay: Some(Duration::from_millis(20)),
            ..FakeIdp::default()
        })
        .await?;
        let shared = signed_in(&harness).await?;
        let refresh = async {
            let mut cookie = rotated_cookie(&harness, &shared).await?;
            for _ in 0..later_refreshes {
                cookie = rotated_cookie(&harness, &cookie).await?;
            }
            Ok::<_, TestError>(cookie)
        };
        let logout = async {
            while harness.idp.refresh_count() <= later_refreshes {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            send(&harness.app, request("logout", Some(&shared), None)?).await
        };
        let (other_tab, logout) = tokio::join!(refresh, logout);
        assert!(logout?.status().is_success());
        assert_eq!(
            refreshed(&harness, &other_tab?).await?.status,
            StatusCode::UNAUTHORIZED,
            "{later_refreshes} later refreshes"
        );
        assert_eq!(harness.idp.revoked().len(), 1);
    }
    Ok(())
}

#[tokio::test]
async fn a_late_logout_of_the_previous_session_keeps_the_new_one() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    let second = rotated_cookie(&harness, &first).await?;
    let signed_in_again = send(
        &harness.app,
        request("exchange", Some(&second), Some(&exchange_body()))?,
    )
    .await?;
    let mut current = cookie_pair(&set_cookie(&signed_in_again).ok_or("exchange set no cookie")?)?;
    for late in [&first, &second] {
        harness.clock.advance(PAST_GRACE);
        let response = send(&harness.app, request("logout", Some(late), None)?).await?;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        current = rotated_cookie(&harness, &current).await?;
    }
    assert!(harness.idp.revoked().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_refused_refresh_leaves_the_cookie_of_a_new_sign_in_alone() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let previous = signed_in(&harness).await?;
    let sign_in = request("exchange", Some(&previous), Some(&exchange_body()))?;
    assert_eq!(send(&harness.app, sign_in).await?.status(), StatusCode::OK);
    for late in [Some(previous.as_str()), None] {
        let refused = send(&harness.app, request("refresh", late, None)?).await?;
        assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(set_cookie(&refused), None);
    }
    Ok(())
}

#[tokio::test]
async fn a_dead_cookie_that_keeps_coming_back_is_one_reuse_and_ends_with_the_sign_out() -> TestResult
{
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    let second = rotated_cookie(&harness, &first).await?;
    rotated_cookie(&harness, &second).await?;
    harness.clock.advance(PAST_GRACE);
    let refused = refreshed(&harness, &first).await?;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    let ended = format!("{:?}", harness.store.snapshot().await);

    for dead in [&first, &second, &first] {
        harness.clock.advance(PAST_GRACE);
        assert_eq!(
            refreshed(&harness, dead).await?.status,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(format!("{:?}", harness.store.snapshot().await), ended);
    harness.assert_reused_logout(&first).await?;

    let again = request("exchange", Some(&first), Some(&exchange_body()))?;
    let again = send(&harness.app, again).await?;
    let new = cookie_pair(&set_cookie(&again).ok_or("exchange set no cookie")?)?;
    assert_eq!(refreshed(&harness, &new).await?.status, StatusCode::OK);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn postgres_recovers_two_lost_responses_until_a_later_cookie_is_used() -> TestResult {
    let migrations = migrations()?;
    let fixture = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    let clock = Arc::new(FakeClock::new());
    let app = router(BrowserSessionState::from_parts(
        local_config()?.with_insecure_local_cookie(true),
        &http_options(&[WEB_ORIGIN])?,
        Arc::new(postgres_store(&pool).await?),
        Arc::new(FakeIdp::default()),
        Arc::clone(&clock),
        Arc::new(RecordingLimiter::default()),
    )?);
    let refresh = async |cookie: &str| -> Result<(StatusCode, Option<String>), TestError> {
        let response = send(&app, request("refresh", Some(cookie), None)?).await?;
        let cookie = set_cookie(&response).as_deref().map(cookie_pair);
        Ok((response.status(), cookie.transpose()?))
    };
    let signed_in = send(&app, request("exchange", None, Some(&exchange_body()))?).await?;
    let first = cookie_pair(&set_cookie(&signed_in).ok_or("exchange set no cookie")?)?;

    let (_, late) = refresh(&first).await?;
    let late = late.ok_or("the first refresh rotates")?;
    clock.advance(PAST_GRACE);
    let (one, other) = tokio::join!(refresh(&first), refresh(&first));
    let (one, other) = (one?, other?);
    assert_eq!((one.0, other.0), (StatusCode::OK, StatusCode::OK));
    assert_ne!(one.1.is_some(), other.1.is_some());
    clock.advance(PAST_GRACE);
    let (status, recovered) = refresh(&first).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(recovered.is_some());

    assert_eq!(refresh(&late).await?, (StatusCode::OK, None));
    assert_eq!(refresh(&first).await?.0, StatusCode::UNAUTHORIZED);
    let live: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM baukit_auth_browser_sessions WHERE revoked_at IS NULL",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(live, 0);
    Ok(())
}

#[derive(Clone, Default)]
pub(super) struct CapturedLogs(Arc<StdMutex<Vec<u8>>>);

impl CapturedLogs {
    pub(super) fn text(&self) -> Result<String, TestError> {
        Ok(String::from_utf8(
            self.0.lock().expect("captured logs").clone(),
        )?)
    }
}

impl std::io::Write for CapturedLogs {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("captured logs").write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn a_failed_revocation_logs_its_cause_without_the_token() -> TestResult {
    let harness = harness(FakeIdp {
        revocation_failure: Some("connection refused"),
        ..FakeIdp::default()
    })
    .await?;
    let cookie = signed_in(&harness).await?;
    let logs = CapturedLogs::default();
    let writer = logs.clone();
    let guard = baukit_test::capture_default(
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish(),
    );

    let response = send(&harness.app, request("logout", Some(&cookie), None)?).await?;

    drop(guard);
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(harness.idp.revoked(), ["refresh-0"]);
    let logs = logs.text()?;
    assert!(
        logs.contains(
            "error=the IdP is unavailable: egress request failed before a complete response \
             arrived: connection refused"
        ),
        "{logs}"
    );
    assert!(!logs.contains("refresh-0"), "{logs}");
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_hanging_idp_leaves_connections_to_other_requests() -> TestResult {
    /// Longer than a request waits for its turn.
    const HANG: Duration = Duration::from_millis(1_200);
    let harness = harness(FakeIdp {
        refresh_delay: Some(HANG),
        ..FakeIdp::default()
    })
    .await?;
    let mut cookies = Vec::new();
    for _ in 0..=CONNECTIONS {
        cookies.push(signed_in(&harness).await?);
    }
    let mut refreshes = tokio::task::JoinSet::new();
    for cookie in &cookies {
        let (app, request) = (harness.app.clone(), request("refresh", Some(cookie), None)?);
        let cookie = cookie.clone();
        refreshes.spawn(async move { Ok::<_, TestError>((cookie, send(&app, request).await?)) });
    }
    tokio::time::sleep(HANG / 2).await;

    let connection = harness.store.connections.try_acquire();
    assert!(connection.is_ok(), "the refreshes hold every connection");
    drop(connection);

    let mut waited = None;
    let mut served = 0;
    for result in refreshes.join_all().await {
        let (cookie, response) = result?;
        if response.status() == StatusCode::OK {
            served += 1;
            continue;
        }
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()[RETRY_AFTER], "1");
        assert!(set_cookie(&response).is_none());
        assert_eq!(json(response).await?["error"]["code"], "unavailable");
        waited = Some(cookie);
    }
    assert_eq!(served, CONNECTIONS / 2);
    let retried = refreshed(&harness, &waited.ok_or("no refresh was refused")?).await?;
    assert_eq!(retried.status, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn a_refresh_limit_must_leave_a_connection() -> TestResult {
    assert!(matches!(
        local_config()?.with_max_concurrent_refreshes(0),
        Err(BrowserSessionConfigError::ZeroRefreshLimit)
    ));
    for (limit, accepted) in [(CONNECTIONS - 1, true), (CONNECTIONS, false)] {
        let config = local_config()?
            .with_insecure_local_cookie(true)
            .with_max_concurrent_refreshes(limit)?;
        let state = BrowserSessionState::from_parts(
            config,
            &http_options(&[WEB_ORIGIN])?,
            Arc::new(MemoryStore::new().await?),
            Arc::new(FakeIdp::default()),
            Arc::new(FakeClock::new()),
            Arc::new(RecordingLimiter::default()),
        );
        assert_eq!(state.is_ok(), accepted, "limit {limit}");
    }
    assert!(ConnectionLimits::new(None, 1).is_ok());
    Ok(())
}

#[tokio::test]
async fn an_expired_session_gets_a_bearer_challenge() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let refused = send(&harness.app, request("refresh", None, None)?).await?;
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        refused.headers()[axum::http::header::WWW_AUTHENTICATE],
        "Bearer"
    );
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn failed_commits_back_off_linearly_across_retries() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    harness.store.failing_commits.store(2, Ordering::SeqCst);
    let started = tokio::time::Instant::now();
    let refreshed = refreshed(&harness, &first).await?;
    let elapsed = started.elapsed();
    assert_eq!(refreshed.status, StatusCode::OK);
    assert!(
        elapsed >= Duration::from_millis(150),
        "expected linear backoff of 50ms + 100ms, saw {elapsed:?}"
    );
    Ok(())
}
