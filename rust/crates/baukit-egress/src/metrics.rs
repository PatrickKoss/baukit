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

const NO_STATUS: &str = "none";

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

pub(crate) fn record_request(destination: &Destination, result: Result<StatusCode, &EgressError>) {
    let (status, outcome) = match result {
        Ok(status) => (status_label(Some(status)), MetricLabel::fixed("success")),
        Err(error) => (
            status_label(error_status(error)),
            MetricLabel::fixed(outcome_label(error)),
        ),
    };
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

const fn outcome_label(error: &EgressError) -> &'static str {
    match error {
        EgressError::CircuitOpen { .. } => "circuit_open",
        EgressError::Saturated => "saturated",
        EgressError::Status {
            status: StatusCode::TOO_MANY_REQUESTS,
            ..
        } => "rate_limited",
        _ => match error.retry_class() {
            RetryClass::RateLimited => "rate_limited",
            RetryClass::RetryAfter(_) | RetryClass::Unavailable => "unavailable",
            RetryClass::Timeout => "timeout",
            RetryClass::Revoked => "revoked",
            RetryClass::Permanent => "permanent",
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registering_again_keeps_recorded_counts() {
        let destination = MetricLabel::fixed("api");
        let recorder = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || {
            register_request_families(&destination);
            record_request(&destination, Ok(StatusCode::OK));
            register_request_families(&destination);
        });
        let total: u64 = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter_map(|(key, _, _, value)| match value {
                metrics_util::debugging::DebugValue::Counter(count)
                    if key.key().name() == EGRESS_REQUESTS_TOTAL =>
                {
                    Some(count)
                }
                _ => None,
            })
            .sum();
        assert_eq!(total, 1);
    }
}
