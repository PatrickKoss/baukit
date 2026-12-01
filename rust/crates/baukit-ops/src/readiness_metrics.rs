//! Per-check readiness gauge. The `check` label is the name the composition root registered.

use baukit_telemetry::metrics;

use crate::CheckStatus;

/// Gauge per registered check: `1` when its last run passed, `0` when it failed or timed out.
pub const READINESS_CHECK_STATUS: &str = "readiness_check_status";

impl CheckStatus {
    /// The status as a log field value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::TimedOut => "timed_out",
        }
    }
}

/// Sets the check's gauge and logs a failed check with its name. The error text stays at `debug`.
pub(crate) fn record(check: &str, status: CheckStatus, error: Option<&str>) {
    let passed = status == CheckStatus::Pass;
    metrics::gauge!(READINESS_CHECK_STATUS, "check" => baukit_telemetry::MetricLabel::bounded(check.to_owned()).as_label()).set(if passed {
        1.0
    } else {
        0.0
    });
    if passed {
        return;
    }
    tracing::warn!(check, status = status.as_str(), "readiness check failed");
    if let Some(error) = error {
        tracing::debug!(check, error, "readiness check error detail");
    }
}

pub(crate) fn describe() {
    metrics::describe_gauge!(
        READINESS_CHECK_STATUS,
        "Last readiness result per dependency check, 1 passed and 0 failed"
    );
}
