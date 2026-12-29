//! Signed calls that come in count under the sender the app is configured for.

use std::{net::SocketAddr, sync::Arc, time::Duration};

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{Request, StatusCode},
};
use baukit_config::{LiveSecret, Secret};
use baukit_http::WEBHOOK_REQUESTS_TOTAL;
use baukit_suite::platform::{
    InMemoryPlatformInbox, PlatformEventDecoder, PlatformReceiver, router,
};
use baukit_test::RefusingPort;
use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt as _;

use crate::{
    database_failure,
    platform_signatures::{FixedClock, Handler, Vector, Vectors, fixture_request},
    system_scope::InSystemScope as _,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const VECTORS: &str =
    include_str!("../../../../fixtures/platform-events/v1/signature-vectors.json");
const LINK_ID: &str = "01999999-9999-7999-8999-999999999990";

/// The labels of every counted call as `sender status outcome`, once per call.
fn counted(recorder: &DebuggingRecorder) -> Vec<String> {
    let mut calls = Vec::new();
    for (key, _, _, value) in recorder.snapshotter().snapshot().into_vec() {
        let DebugValue::Counter(count) = value else {
            continue;
        };
        if key.key().name() != WEBHOOK_REQUESTS_TOTAL {
            continue;
        }
        let labels: Vec<_> = key.key().labels().map(metrics::Label::value).collect();
        for _ in 0..count {
            calls.push(labels.join(" "));
        }
    }
    calls.sort();
    calls
}

fn hub_receiver(vector: &Vector) -> TestResult<Router> {
    let hub = vector.headers["x-suite-source"].clone();
    let receiver = PlatformReceiver::new(
        PlatformEventDecoder::new(hub, None)?,
        LiveSecret::fixed(Secret::new(vector.secret.clone())),
        None,
        Arc::new(InMemoryPlatformInbox::default()),
        Arc::new(Handler),
    )?;
    Ok(router(
        receiver.with_clock(Arc::new(FixedClock(vector.timestamp))),
    ))
}

#[tokio::test]
async fn hub_events_count_with_and_without_a_valid_signature() -> TestResult {
    let vectors: Vectors = serde_json::from_str(VECTORS)?;
    let signed = vectors.vectors.first().ok_or("no vector")?;
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let app = hub_receiver(signed)?;

    let accepted = app.clone().oneshot(fixture_request(signed)).await?;
    assert_eq!(accepted.status(), StatusCode::NO_CONTENT);
    let hub = &signed.headers["x-suite-source"];
    assert_eq!(counted(&recorder), [format!("{hub} 204 success")]);

    let mut forged = fixture_request(signed);
    forged
        .headers_mut()
        .insert("x-suite-signature", "v1=00".parse()?);
    let refused = app.oneshot(forged).await?;
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(counted(&recorder), [format!("{hub} 401 revoked")]);
    Ok(())
}

/// The database is unreachable, so a call from a registered peer ends with `503`.
#[tokio::test]
async fn peer_calls_name_registered_peers_only() -> TestResult {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let down = RefusingPort::new()?;
    let pool = PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(50))
        .connect_lazy(&format!("postgres://suite:suite@{}/suite", down.address()))?;
    let app = database_failure::router("alpha", "beta", pool)?;

    for path in [
        format!("/suite/inbound/{LINK_ID}"),
        format!("/suite/links/{LINK_ID}/revoke"),
    ] {
        for source in ["beta", "person@example.com"] {
            let mut request = Request::post(&path)
                .header("content-type", "application/json")
                .header("x-suite-source", source)
                .header("x-suite-delivery-id", LINK_ID)
                .header(
                    "x-suite-timestamp",
                    jiff::Timestamp::now().as_second().to_string(),
                )
                .header("x-suite-signature", format!("v1={}", "0".repeat(64)))
                .body(Body::from("{}"))?;
            let client = SocketAddr::from(([192, 0, 2, 1], 4000));
            request.extensions_mut().insert(ConnectInfo(client));
            app.clone().oneshot(request).in_system_scope().await?;
        }
        assert_eq!(
            counted(&recorder),
            ["beta 503 unavailable", "unknown 401 revoked"],
            "{path}"
        );
    }
    Ok(())
}
