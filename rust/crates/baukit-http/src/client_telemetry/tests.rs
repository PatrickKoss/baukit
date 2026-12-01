use std::{
    collections::BTreeMap,
    fmt,
    sync::{Arc, Mutex},
};

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use tracing::{Level, Subscriber, field::Visit};
use tracing_subscriber::{Layer, Registry, layer::SubscriberExt as _};

use super::*;

const TRACE_ID: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
const RESPONSE_LIMIT: usize = 1024;

type Fields = BTreeMap<String, String>;

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<(Level, Fields)>>>);

impl Captured {
    fn events(&self) -> Vec<(Level, Fields)> {
        self.0
            .lock()
            .map(|events| events.clone())
            .unwrap_or_default()
    }
}

struct FieldVisitor<'a>(&'a mut Fields);

impl Visit for FieldVisitor<'_> {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.0.insert(field.name().to_owned(), value.to_owned());
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn fmt::Debug) {
        self.0.insert(field.name().to_owned(), format!("{value:?}"));
    }
}

impl<S: Subscriber> Layer<S> for Captured {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        if event.metadata().target() != CLIENT_TELEMETRY_TARGET {
            return;
        }
        let mut fields = Fields::new();
        event.record(&mut FieldVisitor(&mut fields));
        if let Ok(mut events) = self.0.lock() {
            events.push((*event.metadata().level(), fields));
        }
    }
}

fn record(attributes: &[(&str, &str)]) -> Value {
    let attributes: Vec<Value> = attributes
        .iter()
        .map(|(key, value)| json!({ "key": key, "value": { "stringValue": value } }))
        .collect();
    json!({ "traceId": TRACE_ID, "severityText": "ERROR", "attributes": attributes })
}

fn logs(records: &[Value]) -> Value {
    json!({ "resourceLogs": [{ "scopeLogs": [{ "logRecords": records }] }] })
}

async fn post_body(
    options: ClientTelemetryOptions,
    body: Vec<u8>,
) -> Result<(StatusCode, Value, Vec<(Level, Fields)>), Box<dyn std::error::Error>> {
    let captured = Captured::default();
    let subscriber = Registry::default().with(captured.clone());
    let _guard = tracing::subscriber::set_default(subscriber);
    let response = client_telemetry_router(options)
        .oneshot(
            Request::post(CLIENT_TELEMETRY_ROUTE)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body))?,
        )
        .await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), RESPONSE_LIMIT).await?;
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, json, captured.events()))
}

#[tokio::test]
async fn relays_allowlisted_attributes_with_the_trace_id() -> Result<(), Box<dyn std::error::Error>>
{
    let body = logs(&[record(&[
        ("exception.type", "TypeError"),
        ("http.route", "/items/{id}"),
        ("request_id", "req-1"),
    ])]);
    let (status, response, events) = post_body(
        ClientTelemetryOptions::default(),
        serde_json::to_vec(&body)?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(response, json!({}));
    let [(level, fields)] = events.as_slice() else {
        return Err(format!("expected one event, got {events:?}").into());
    };
    assert_eq!(*level, Level::ERROR);
    assert_eq!(fields.get("trace_id").map(String::as_str), Some(TRACE_ID));
    assert_eq!(
        fields.get("exception_type").map(String::as_str),
        Some("TypeError")
    );
    assert_eq!(
        fields.get("http_route").map(String::as_str),
        Some("/items/{id}")
    );
    assert_eq!(fields.get("request_id").map(String::as_str), Some("req-1"));
    Ok(())
}

#[tokio::test]
async fn strips_attributes_outside_the_allowlist() -> Result<(), Box<dyn std::error::Error>> {
    let body = logs(&[record(&[
        ("exception.type", "TypeError"),
        ("user.email", "someone@example.com"),
        ("exception.message", "secret detail"),
    ])]);
    let (status, _, events) = post_body(
        ClientTelemetryOptions::default(),
        serde_json::to_vec(&body)?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        events.len(),
        1,
        "debug detail must not be relayed by default"
    );
    let rendered = format!("{events:?}");
    assert!(!rendered.contains("someone@example.com"), "{rendered}");
    assert!(!rendered.contains("secret detail"), "{rendered}");
    Ok(())
}

#[tokio::test]
async fn relays_debug_attributes_only_when_enabled() -> Result<(), Box<dyn std::error::Error>> {
    let body = logs(&[record(&[
        ("exception.type", "TypeError"),
        ("exception.message", "boom"),
    ])]);
    let options = ClientTelemetryOptions {
        accept_debug: true,
        ..ClientTelemetryOptions::default()
    };
    let (_, _, events) = post_body(options, serde_json::to_vec(&body)?).await?;
    let detail = events
        .iter()
        .find(|(level, _)| *level == Level::DEBUG)
        .ok_or("missing debug event")?;
    assert_eq!(
        detail.1.get("exception_message").map(String::as_str),
        Some("boom")
    );
    Ok(())
}

#[tokio::test]
async fn rejects_an_oversized_payload() -> Result<(), Box<dyn std::error::Error>> {
    let options = ClientTelemetryOptions {
        max_body_bytes: 64,
        ..ClientTelemetryOptions::default()
    };
    let body = serde_json::to_vec(&logs(&[record(&[("exception.type", "TypeError")])]))?;
    assert!(body.len() > options.max_body_bytes);
    let (status, _, events) = post_body(options, body).await?;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(events.is_empty());
    Ok(())
}

#[tokio::test]
async fn rejects_a_body_that_is_not_otlp_json() -> Result<(), Box<dyn std::error::Error>> {
    let (status, _, events) =
        post_body(ClientTelemetryOptions::default(), b"not json".to_vec()).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(events.is_empty());
    Ok(())
}

#[tokio::test]
async fn counts_records_over_the_cap_as_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let options = ClientTelemetryOptions {
        max_records: 1,
        ..ClientTelemetryOptions::default()
    };
    let one = record(&[("exception.type", "TypeError")]);
    let body = logs(&[one.clone(), one.clone(), one]);
    let (status, response, events) = post_body(options, serde_json::to_vec(&body)?).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        response,
        json!({ "partialSuccess": { "rejectedLogRecords": 2 } })
    );
    assert_eq!(events.len(), 1);
    Ok(())
}

#[test]
fn drops_invalid_trace_ids_and_unsafe_values() {
    let request: payload::LogsRequest = serde_json::from_value(json!({
        "resourceLogs": [{ "scopeLogs": [{ "logRecords": [
            { "traceId": "00000000000000000000000000000000", "attributes": [
                { "key": "exception.type", "value": { "stringValue": "line\nbreak" } },
                { "key": "app.version", "value": { "stringValue": "1.2.3" } },
                { "key": "component.name", "value": { "intValue": "7" } }
            ] },
            { "traceId": "4BF92F3577B34DA6A3CE929D0E0E4736", "attributes": [
                { "key": "http.route", "value": { "stringValue": "x".repeat(257) } }
            ] }
        ] }] }]
    }))
    .unwrap_or_default();
    let batch = payload::filter(request, DEFAULT_MAX_RECORDS, false);
    let [first, second] = batch.reports.as_slice() else {
        panic!("expected two reports, got {:?}", batch.reports);
    };
    assert_eq!(first.trace_id, None);
    assert_eq!(first.attributes, vec![("app.version", "1.2.3".to_owned())]);
    assert_eq!(second.trace_id, None, "uppercase trace ids are not W3C");
    assert!(second.attributes.is_empty());
}
