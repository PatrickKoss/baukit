use std::{future::pending, time::Duration};

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode},
    routing::post,
};
use baukit_http::{WEBHOOK_REQUESTS_TOTAL, count_webhooks, count_webhooks_by};
use baukit_telemetry::MetricLabel;
use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use tower::ServiceExt as _;

type Sample = (String, String, String, u64);

fn webhook_samples(recorder: &DebuggingRecorder) -> Vec<Sample> {
    let mut samples: Vec<_> = recorder
        .snapshotter()
        .snapshot()
        .into_vec()
        .into_iter()
        .filter(|(key, ..)| key.key().name() == WEBHOOK_REQUESTS_TOTAL)
        .map(|(key, .., value)| {
            let label = |name| {
                key.key()
                    .labels()
                    .find(|label| label.key() == name)
                    .map_or_else(String::new, |label| label.value().to_owned())
            };
            let DebugValue::Counter(count) = value else {
                panic!("{WEBHOOK_REQUESTS_TOTAL} is a counter");
            };
            (label("sender"), label("status"), label("outcome"), count)
        })
        .collect();
    samples.sort();
    samples
}

fn sample(sender: &str, status: &str, outcome: &str, count: u64) -> Sample {
    (sender.into(), status.into(), outcome.into(), count)
}

fn request(method: Method) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri("/webhooks")
        .body(Body::empty())
        .expect("request")
}

#[tokio::test]
async fn every_answer_counts_once_with_the_outcome_the_sender_sees() {
    for (status, outcome) in [
        (StatusCode::NO_CONTENT, "success"),
        (StatusCode::UNAUTHORIZED, "revoked"),
        (StatusCode::UNPROCESSABLE_ENTITY, "permanent"),
        (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
        (StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
    ] {
        let recorder = DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let app = Router::new().route(
            "/webhooks",
            post(move || async move { status }).route_layer(count_webhooks("billing")),
        );
        assert_eq!(
            webhook_samples(&recorder),
            [sample("billing", "", "", 0)],
            "the series exists before the first call"
        );

        let wrong_method = app.clone().oneshot(request(Method::GET)).await;
        assert_eq!(
            wrong_method.expect("answer").status(),
            StatusCode::METHOD_NOT_ALLOWED
        );
        let answer = app.oneshot(request(Method::POST)).await.expect("answer");
        assert_eq!(answer.status(), status);

        assert_eq!(
            webhook_samples(&recorder),
            [
                sample("billing", "", "", 0),
                sample("billing", status.as_str(), outcome, 1),
            ]
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_call_that_ends_without_an_answer_is_canceled() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let app = Router::new().route(
        "/webhooks",
        post(pending::<StatusCode>).route_layer(count_webhooks("billing")),
    );

    let answer = tokio::time::timeout(Duration::from_secs(1), app.oneshot(request(Method::POST)));
    assert!(answer.await.is_err());

    assert!(webhook_samples(&recorder).contains(&sample("billing", "none", "canceled", 1)));
}

#[tokio::test]
async fn a_sender_nobody_configured_counts_as_unknown() {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let configured = count_webhooks_by(|headers| {
        (headers.get("x-sender")? == "partner").then(|| MetricLabel::fixed("partner"))
    });
    let app = Router::new().route(
        "/webhooks",
        post(|| async { StatusCode::UNAUTHORIZED }).route_layer(configured),
    );

    for sender in ["partner", "someone@example.com", "x"] {
        let mut request = request(Method::POST);
        let value = sender.parse().expect("header");
        request.headers_mut().insert("x-sender", value);
        app.clone().oneshot(request).await.expect("answer");
    }

    assert_eq!(
        webhook_samples(&recorder),
        [
            sample("partner", "401", "revoked", 1),
            sample("unknown", "401", "revoked", 2),
        ]
    );
}
