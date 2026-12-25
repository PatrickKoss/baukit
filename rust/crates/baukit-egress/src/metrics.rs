use std::time::Duration;

use axum::http::StatusCode;
use baukit_http::RetryClass;
use baukit_resilience::BreakerState;
use baukit_telemetry::MetricLabel;

use crate::EgressError;

/// Counter of outbound requests by `destination`, `status` and `outcome`.
pub const EGRESS_REQUESTS_TOTAL: &str = "egress_requests_total";
/// Histogram of the time to the response headers, by `destination`.
pub const EGRESS_REQUEST_DURATION_SECONDS: &str = "egress_request_duration_seconds";
/// Gauge of the worst breaker state per `destination`: 0 closed, 1 half-open, 2 open.
pub const EGRESS_CIRCUIT_STATE: &str = "egress_circuit_state";
/// Counter of breaker transitions by `destination` and `to`.
pub const EGRESS_CIRCUIT_TRANSITIONS_TOTAL: &str = "egress_circuit_transitions_total";
/// Gauge, always 1, of the hosts each client's options name, by `destination` and
/// `server_address`.
pub const EGRESS_DESTINATION_INFO: &str = "egress_destination_info";

const NO_STATUS: &str = "none";
pub(crate) const SUCCESS: &str = "success";

/// The name of one client's destination, fixed when the client is built.
pub(crate) type Destination = MetricLabel;

/// Registers both request families at zero so a scrape lists them before the first call.
///
/// The Prometheus exporter renders a family only once it holds a series, so
/// describing it is not enough. The series carry only `destination`, which
/// every real series also has, and never invent a `status` or `outcome`.
pub(crate) fn register_request_families(destination: &Destination) {
    metrics::describe_counter!(EGRESS_REQUESTS_TOTAL, "Outbound requests");
    metrics::describe_histogram!(
        EGRESS_REQUEST_DURATION_SECONDS,
        "Time to the outbound response headers in seconds"
    );
    metrics::counter!(EGRESS_REQUESTS_TOTAL, "destination" => destination.as_label()).increment(0);
    let _registered = metrics::histogram!(EGRESS_REQUEST_DURATION_SECONDS, "destination" => destination.as_label());
}

/// Lists one configured host, or the fixed word that stands for the others.
pub(crate) fn record_destination_info(destination: &Destination, server_address: &MetricLabel) {
    metrics::describe_gauge!(EGRESS_DESTINATION_INFO, "Configured outbound hosts");
    metrics::gauge!(
        EGRESS_DESTINATION_INFO,
        "destination" => destination.as_label(),
        "server_address" => server_address.as_label()
    )
    .set(1.0);
}

/// Counts one call. A connected tunnel succeeds without a status.
pub(crate) fn record_request(
    destination: &Destination,
    result: Result<Option<StatusCode>, &EgressError>,
) {
    match result {
        Ok(status) => record_outcome(destination, status, SUCCESS),
        Err(error) => record_outcome(destination, error_status(error), outcome_label(error)),
    }
}

/// Counts one call under an `outcome` from a fixed set.
pub(crate) fn record_outcome(
    destination: &Destination,
    status: Option<StatusCode>,
    outcome: &'static str,
) {
    let status = status_label(status);
    let outcome = MetricLabel::fixed(outcome);
    metrics::counter!(
        EGRESS_REQUESTS_TOTAL,
        "destination" => destination.as_label(),
        "status" => status.as_label(),
        "outcome" => outcome.as_label()
    )
    .increment(1);
}

pub(crate) fn record_duration(destination: &Destination, elapsed: Duration) {
    metrics::histogram!(EGRESS_REQUEST_DURATION_SECONDS, "destination" => destination.as_label())
        .record(elapsed.as_secs_f64());
}

pub(crate) fn record_transition(destination: &Destination, to: BreakerState) {
    metrics::counter!(
        EGRESS_CIRCUIT_TRANSITIONS_TOTAL,
        "destination" => destination.as_label(),
        "to" => to.as_str()
    )
    .increment(1);
}

pub(crate) fn record_state(destination: &Destination, worst: BreakerState) {
    metrics::gauge!(EGRESS_CIRCUIT_STATE, "destination" => destination.as_label())
        .set(f64::from(worst.gauge_value()));
}

/// The numeric status code, a set HTTP bounds, or `none`.
fn status_label(status: Option<StatusCode>) -> MetricLabel {
    status.map_or(MetricLabel::fixed(NO_STATUS), |status| {
        MetricLabel::bounded(status.as_u16().to_string())
    })
}

const fn error_status(error: &EgressError) -> Option<StatusCode> {
    match error {
        EgressError::Status { status, .. } => Some(*status),
        _ => None,
    }
}

pub(crate) const fn outcome_label(error: &EgressError) -> &'static str {
    match error {
        EgressError::CircuitOpen { .. } => "circuit_open",
        EgressError::Saturated => "saturated",
        EgressError::Status {
            status: StatusCode::TOO_MANY_REQUESTS,
            ..
        } => "rate_limited",
        _ => class_label(error.retry_class()),
    }
}

pub(crate) const fn class_label(class: RetryClass) -> &'static str {
    match class {
        RetryClass::RateLimited => "rate_limited",
        RetryClass::RetryAfter(_) | RetryClass::Unavailable => "unavailable",
        RetryClass::Timeout => "timeout",
        RetryClass::Revoked => "revoked",
        RetryClass::Permanent => "permanent",
    }
}
