//! Relay for client error reports sent as OTLP/HTTP JSON logs.
//!
//! Browsers and mobile apps cannot reach the collector, so they post their error reports to
//! [`CLIENT_TELEMETRY_ROUTE`] on the API. The relay caps the body size and the record count,
//! drops every attribute outside [`DEFAULT_ATTRIBUTE_KEYS`] (and [`DEBUG_ATTRIBUTE_KEYS`] when
//! [`ClientTelemetryOptions::accept_debug`] is set), and writes each report as one structured
//! log line with its `trace_id`. Nothing from the request is stored.
//!
//! The router has no rate limiter and no authentication of its own. Callers merge it behind
//! the IP rate limiter like any other public route.

mod payload;
#[cfg(test)]
mod tests;

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::json;

pub use payload::{ClientErrorReport, DEBUG_ATTRIBUTE_KEYS, DEFAULT_ATTRIBUTE_KEYS};

/// Path of the OTLP/HTTP logs endpoint clients post their error reports to.
pub const CLIENT_TELEMETRY_ROUTE: &str = "/telemetry/v1/logs";

/// Tracing target of the log lines the relay writes.
pub const CLIENT_TELEMETRY_TARGET: &str = "baukit_http::client_telemetry";

const DEFAULT_MAX_BODY_BYTES: usize = 16 * 1024;
const DEFAULT_MAX_RECORDS: usize = 20;

/// Limits of the client telemetry relay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientTelemetryOptions {
    /// Largest accepted request body. Larger bodies get `413`.
    pub max_body_bytes: usize,
    /// Records relayed per request. The rest count as rejected in the OTLP response.
    pub max_records: usize,
    /// Relays [`DEBUG_ATTRIBUTE_KEYS`] as `debug` lines. Off by default, so a client cannot raise
    /// what the server logs by sending debug fields.
    pub accept_debug: bool,
}

impl Default for ClientTelemetryOptions {
    fn default() -> Self {
        Self {
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
            max_records: DEFAULT_MAX_RECORDS,
            accept_debug: false,
        }
    }
}

/// Serves `POST` [`CLIENT_TELEMETRY_ROUTE`]. Merge it behind the IP rate limiter.
pub fn client_telemetry_router(options: ClientTelemetryOptions) -> Router {
    Router::new()
        .route(CLIENT_TELEMETRY_ROUTE, post(relay))
        .layer(DefaultBodyLimit::max(options.max_body_bytes))
        .with_state(options)
}

async fn relay(State(options): State<ClientTelemetryOptions>, body: Bytes) -> Response {
    let Ok(request) = serde_json::from_slice::<payload::LogsRequest>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let batch = payload::filter(request, options.max_records, options.accept_debug);
    for report in &batch.reports {
        emit(report);
    }
    if batch.rejected == 0 {
        return Json(json!({})).into_response();
    }
    Json(json!({ "partialSuccess": { "rejectedLogRecords": batch.rejected } })).into_response()
}

fn emit(report: &ClientErrorReport) {
    tracing::error!(
        target: CLIENT_TELEMETRY_TARGET,
        trace_id = report.trace_id.as_deref(),
        exception_type = report.attribute("exception.type"),
        component_name = report.attribute("component.name"),
        http_route = report.attribute("http.route"),
        app_version = report.attribute("app.version"),
        app_build = report.attribute("app.build"),
        request_id = report.attribute("request_id"),
        "client error"
    );
    if report.debug_attributes.is_empty() {
        return;
    }
    tracing::debug!(
        target: CLIENT_TELEMETRY_TARGET,
        trace_id = report.trace_id.as_deref(),
        exception_message = report.debug_attribute("exception.message"),
        exception_stacktrace = report.debug_attribute("exception.stacktrace"),
        navigation_steps = report.debug_attribute("navigation.steps"),
        "client error detail"
    );
}
