#![cfg(test)]
//! Every outbound request carries the active span's W3C trace context.

use std::{
    net::{IpAddr, Ipv4Addr},
    sync::{Arc, Mutex},
};

use axum::{Router, extract::State, http::HeaderMap, routing::get};
use baukit_egress::{AddressPolicy, EgressOptions, EgressRequest, GuardedClient, StaticResolver};
use baukit_telemetry::{
    OpenTelemetrySpanExt as _,
    opentelemetry::trace::{SpanKind, TraceContextExt as _},
    testing::TraceCapture,
};
use tokio::net::TcpListener;
use tracing::Instrument as _;
use url::Url;

const HOST: &str = "provider.test";
const CALLER_TRACEPARENT: &str = "00-11111111111111111111111111111111-2222222222222222-01";

type Seen = Arc<Mutex<Vec<HeaderMap>>>;

async fn record(State(seen): State<Seen>, headers: HeaderMap) -> &'static str {
    if let Ok(mut seen) = seen.lock() {
        seen.push(headers);
    }
    "ok"
}

async fn provider() -> Result<(Url, Seen), Box<dyn std::error::Error>> {
    let seen = Seen::default();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    let app = Router::new()
        .route("/call", get(record))
        .with_state(Arc::clone(&seen));
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok((Url::parse(&format!("http://{HOST}:{port}/call"))?, seen))
}

fn client() -> Result<GuardedClient, Box<dyn std::error::Error>> {
    let resolver =
        Arc::new(StaticResolver::new().with_host(HOST, [IpAddr::V4(Ipv4Addr::LOCALHOST)]));
    let options = EgressOptions::default().with_policy(AddressPolicy::AllowLoopback);
    Ok(GuardedClient::with_resolver("provider", resolver, options)?)
}

fn header(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

#[tokio::test]
async fn outbound_request_carries_the_active_trace() -> Result<(), Box<dyn std::error::Error>> {
    let capture = TraceCapture::install();
    let (url, seen) = provider().await?;
    let client = client()?;

    let caller = tracing::info_span!("job");
    let trace_id = caller.context().span().span_context().trace_id();
    let stale = HeaderMap::from_iter([(
        axum::http::HeaderName::from_static("traceparent"),
        axum::http::HeaderValue::from_static(CALLER_TRACEPARENT),
    )]);
    client
        .execute(EgressRequest::get(url.clone()).with_headers(stale))
        .instrument(caller)
        .await?;
    client.execute(EgressRequest::get(url)).await?;

    let seen = seen.lock().map(|seen| seen.clone()).unwrap_or_default();
    let [traced, untraced] = seen.as_slice() else {
        panic!("the provider saw two requests: {seen:?}");
    };
    let Some(traceparent) = header(traced, "traceparent") else {
        panic!("the traced request carries traceparent");
    };
    assert!(
        traceparent.starts_with(&format!("00-{trace_id}-")),
        "{traceparent}"
    );
    let Some(egress) = capture.span("egress.request") else {
        panic!("the egress span was exported");
    };
    assert_eq!(
        traceparent,
        format!("00-{trace_id}-{}-01", egress.span_context.span_id()),
        "the provider's parent is the egress client span"
    );
    assert_eq!(egress.span_kind, SpanKind::Client);
    assert_eq!(
        header(untraced, "traceparent").map(|value| value.len()),
        Some(55)
    );
    assert!(
        !header(untraced, "traceparent")
            .unwrap_or_default()
            .contains(&trace_id.to_string())
    );
    Ok(())
}
