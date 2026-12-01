//! Authentication decision counter, span fields and denial lines. Never the token.

use baukit_telemetry::MetricLabel;

use crate::{AuthRejection, Principal};

/// Counter of bearer authentication decisions by `outcome` and `reason`.
pub const AUTH_DECISIONS_TOTAL: &str = "auth_decisions_total";

const ALLOWED: &str = "allowed";
const DENIED: &str = "denied";
const VERIFIED: &str = "verified";

/// Every `(outcome, reason)` pair the counter can carry.
const DECISIONS: [(&str, &str); 6] = [
    (ALLOWED, VERIFIED),
    (DENIED, "missing_token"),
    (DENIED, "invalid_token"),
    (DENIED, "expired_token"),
    (DENIED, "unavailable"),
    (DENIED, "misconfigured"),
];

impl AuthRejection {
    /// The bounded reason code of this rejection, used as a metric label and log field.
    #[must_use]
    pub const fn reason(self) -> &'static str {
        match self {
            Self::Unauthenticated => "missing_token",
            Self::InvalidToken => "invalid_token",
            Self::ExpiredToken => "expired_token",
            Self::Unavailable => "unavailable",
            Self::Misconfigured => "misconfigured",
            Self::PermissionDenied => "permission_denied",
        }
    }
}

/// Registers every decision series at zero.
pub(crate) fn describe() {
    metrics::describe_counter!(
        AUTH_DECISIONS_TOTAL,
        "Bearer authentication decisions by outcome and reason"
    );
    for (outcome, reason) in DECISIONS {
        metrics::counter!(
            AUTH_DECISIONS_TOTAL,
            "outcome" => MetricLabel::fixed(outcome).as_label(),
            "reason" => MetricLabel::fixed(reason).as_label()
        )
        .absolute(0);
    }
}

/// Counts one decision, records it on the current span and logs a denial with its reason.
pub(crate) fn record(result: &Result<Principal, AuthRejection>) {
    let (outcome, reason) = match result {
        Ok(_) => (ALLOWED, VERIFIED),
        Err(rejection) => (DENIED, rejection.reason()),
    };
    metrics::counter!(
        AUTH_DECISIONS_TOTAL,
        "outcome" => MetricLabel::fixed(outcome).as_label(),
        "reason" => MetricLabel::fixed(reason).as_label()
    )
    .increment(1);
    let span = tracing::Span::current();
    span.record("enduser.authenticated", result.is_ok());
    span.record("auth.decision", outcome);
    if result.is_err() {
        tracing::info!(reason, "bearer authentication denied");
    }
}

/// Runs [`describe`] once per process.
pub(crate) fn describe_once() {
    static DESCRIBED: std::sync::Once = std::sync::Once::new();
    DESCRIBED.call_once(describe);
}

#[cfg(test)]
mod tests {
    use metrics_util::debugging::{DebugValue, DebuggingRecorder};

    use super::*;

    #[test]
    fn decisions_count_by_outcome_and_reason_from_zero() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || {
            describe();
            record(&Err(AuthRejection::ExpiredToken));
            record(&Err(AuthRejection::ExpiredToken));
            record(&Err(AuthRejection::Unauthenticated));
        });
        let mut counts = Vec::new();
        for (key, _, _, value) in snapshotter.snapshot().into_vec() {
            assert_eq!(key.key().name(), AUTH_DECISIONS_TOTAL);
            let labels: Vec<String> = key.key().labels().map(|l| l.value().to_owned()).collect();
            let DebugValue::Counter(count) = value else {
                panic!("not a counter");
            };
            counts.push((labels.join("/"), count));
        }
        assert_eq!(counts.len(), DECISIONS.len());
        let get = |name: &str| counts.iter().find(|(key, _)| key == name).map(|(_, c)| *c);
        assert_eq!(get("denied/expired_token"), Some(2));
        assert_eq!(get("denied/missing_token"), Some(1));
        assert_eq!(get("allowed/verified"), Some(0));
    }
}
