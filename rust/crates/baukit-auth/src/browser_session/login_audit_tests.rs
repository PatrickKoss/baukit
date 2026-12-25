use baukit_audit::{AuditAction, AuditError, AuditEvents};

use super::*;

#[derive(Clone)]
struct BrokenAuditLog;

impl AuditEvents for BrokenAuditLog {
    async fn record(&self, _action: AuditAction<'_>, _at: Timestamp) -> Result<(), AuditError> {
        Err(AuditError::Store("connection refused".into()))
    }
}

#[tokio::test]
async fn a_sign_in_that_cannot_be_recorded_answers_503_with_retry_after() -> TestResult {
    let state = BrowserSessionState::from_parts(
        local_config()?.with_insecure_local_cookie(true),
        &http_options(&[WEB_ORIGIN])?,
        Arc::new(MemoryStore::new().await?),
        Arc::new(FakeIdp::default()),
        Arc::new(FakeClock::new()),
        Arc::new(RecordingLimiter::default()),
    )?
    .with_audit_events(BrokenAuditLog);

    let response = send(
        &router(state),
        request("exchange", None, Some(&exchange_body()))?,
    )
    .await?;

    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.headers()[RETRY_AFTER], "5");
    assert!(!response.headers().contains_key(SET_COOKIE));
    let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await?)?;
    assert_eq!(body["error"]["code"], "audit_unavailable");
    Ok(())
}
