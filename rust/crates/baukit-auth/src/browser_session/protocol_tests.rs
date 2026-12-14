//! Every BffSessionFamily step and the ErasureSaga `Login` export one
//! `baukit.protocol` span event with role nodes and outcome flags only.

use baukit_telemetry::testing::TraceCapture;
use jiff::SignedDuration;
use tracing::Instrument as _;

use super::tests::{
    FakeIdp, TestResult, harness, refreshed, request, rotated_cookie, send, signed_in,
};

fn event(model: &str, node: &str, name: &str, otel: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut attributes = vec![
        ("protocol.event".to_owned(), name.to_owned()),
        ("protocol.model".to_owned(), model.to_owned()),
        ("protocol.node".to_owned(), node.to_owned()),
    ];
    attributes.extend(
        otel.iter()
            .map(|(key, value)| (format!("protocol.{key}"), (*value).to_owned())),
    );
    attributes.sort();
    attributes
}

fn family(node: &str, name: &str, otel: &[(&str, &str)]) -> Vec<(String, String)> {
    event("BffSessionFamily", node, name, otel)
}

#[tokio::test]
async fn sign_in_rotations_and_a_revoking_replay_export_their_steps() -> TestResult {
    let capture = TraceCapture::install();
    let harness = harness(FakeIdp::default()).await?;
    async {
        let first = signed_in(&harness).await?;
        let second = rotated_cookie(&harness, &first).await?;
        let grace = refreshed(&harness, &first).await?;
        assert!(grace.set_cookie.is_none(), "a grace replay sets no cookie");
        rotated_cookie(&harness, &second).await?;
        harness
            .clock
            .advance(SignedDuration::from_secs(10) + SignedDuration::from_millis(1));
        refreshed(&harness, &first).await?;
        TestResult::Ok(())
    }
    .instrument(tracing::info_span!("browser"))
    .await?;

    let rotation = [
        family("refresh", "Begin", &[]),
        family("refresh", "IdpRefresh", &[("logged_out", "false")]),
        family("refresh", "CommitStore", &[]),
    ];
    let mut expected = vec![event("ErasureSaga", "user", "Login", &[])];
    expected.extend(rotation.clone());
    expected.extend([
        family("refresh", "Begin", &[]),
        family(
            "refresh",
            "Replay",
            &[("access", "true"), ("logged_out", "false")],
        ),
    ]);
    expected.extend(rotation);
    expected.extend([
        family("refresh", "Begin", &[]),
        family(
            "refresh",
            "Replay",
            &[("access", "false"), ("logged_out", "true")],
        ),
    ]);
    assert_eq!(capture.protocol_events(), expected);
    Ok(())
}

#[tokio::test]
async fn a_lost_rotation_recovers_the_unused_head() -> TestResult {
    let capture = TraceCapture::install();
    let harness = harness(FakeIdp::default()).await?;
    async {
        let first = signed_in(&harness).await?;
        rotated_cookie(&harness, &first).await?;
        harness
            .clock
            .advance(SignedDuration::from_secs(10) + SignedDuration::from_millis(1));
        rotated_cookie(&harness, &first).await?;
        TestResult::Ok(())
    }
    .instrument(tracing::info_span!("browser"))
    .await?;

    let expected = [
        event("ErasureSaga", "user", "Login", &[]),
        family("refresh", "Begin", &[]),
        family("refresh", "IdpRefresh", &[("logged_out", "false")]),
        family("refresh", "CommitStore", &[]),
        family("refresh", "Begin", &[]),
        family("clock", "GraceLapse", &[]),
        family("refresh", "RecoverHead", &[("logged_out", "false")]),
        family("refresh", "CommitStore", &[]),
    ];
    assert_eq!(capture.protocol_events(), expected);
    Ok(())
}

#[tokio::test]
async fn a_logout_with_a_replaced_cookie_exports_the_revocation() -> TestResult {
    let capture = TraceCapture::install();
    let harness = harness(FakeIdp::default()).await?;
    async {
        let first = signed_in(&harness).await?;
        let second = rotated_cookie(&harness, &first).await?;
        rotated_cookie(&harness, &second).await?;
        send(&harness.app, request("logout", Some(&first), None)?).await?;
        TestResult::Ok(())
    }
    .instrument(tracing::info_span!("browser"))
    .await?;

    let events = capture.protocol_events();
    assert_eq!(
        events.last(),
        Some(&family(
            "browser",
            "Logout",
            &[("gone", "false"), ("revoked", "true")]
        ))
    );
    Ok(())
}
