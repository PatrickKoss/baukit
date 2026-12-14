use super::*;

async fn stored_refresh_tokens(harness: &Harness) -> Result<Vec<String>, TestError> {
    let mut tokens = Vec::new();
    for row in harness.store.snapshot().await.values() {
        if row.rotated_to.is_none() && row.revoked_at.is_none() {
            tokens.push(opened(&harness.store.keys, row, REFRESH_TOKEN_FIELD).await?);
        }
    }
    Ok(tokens)
}

#[tokio::test]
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
async fn logout_with_a_stale_rotated_cookie_keeps_the_live_family() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    let second = rotated_cookie(&harness, &first).await?;
    let third = rotated_cookie(&harness, &second).await?;
    harness.clock.advance(SignedDuration::from_secs(11));
    let response = send(&harness.app, request("logout", Some(&first), None)?).await?;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(harness.store.snapshot().await.len(), 3);
    assert!(harness.idp.revoked().is_empty());
    assert_eq!(refreshed(&harness, &third).await?.status, StatusCode::OK);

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
async fn logout_past_the_lost_response_cap_keeps_the_family() -> TestResult {
    let harness = harness(FakeIdp::default()).await?;
    let first = signed_in(&harness).await?;
    let second = rotated_cookie(&harness, &first).await?;
    harness.clock.advance(SignedDuration::from_secs(301));
    let response = send(&harness.app, request("logout", Some(&first), None)?).await?;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(harness.idp.revoked().is_empty());
    assert_eq!(refreshed(&harness, &second).await?.status, StatusCode::OK);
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

#[derive(Clone, Default)]
struct CapturedLogs(Arc<StdMutex<Vec<u8>>>);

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
    let logs = String::from_utf8(logs.0.lock().expect("captured logs").clone())?;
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
