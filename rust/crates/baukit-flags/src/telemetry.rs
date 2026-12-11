use baukit_telemetry::MetricLabel;

use crate::result::FlagResult;

/// Counter of flag evaluations, by `key`, `variant` and `reason`.
pub const FEATURE_FLAG_EVALUATIONS_TOTAL: &str = "baukit_feature_flag_evaluations_total";

const NO_VARIANT: &str = "";

/// Adds the `feature_flag.evaluation` event to the current span and counts the evaluation.
///
/// The event carries the OpenTelemetry feature-flag attributes:
/// `feature_flag.key`, `feature_flag.provider.name`, `feature_flag.result.variant`,
/// `feature_flag.result.reason` and, on failure, `error.type`.
pub(crate) fn record<T>(provider: &'static str, result: &FlagResult<T>) {
    let variant = result.variant.as_deref().unwrap_or(NO_VARIANT);
    let reason = result.reason.as_str();
    let error_type = result.error_code.map(crate::ErrorCode::as_str);
    tracing::info!(
        "feature_flag.key" = result.key.as_str(),
        "feature_flag.provider.name" = provider,
        "feature_flag.result.variant" = variant,
        "feature_flag.result.reason" = reason,
        "error.type" = error_type,
        "feature_flag.evaluation"
    );
    metrics::counter!(
        FEATURE_FLAG_EVALUATIONS_TOTAL,
        "key" => declared(&result.key).as_label(),
        "variant" => declared(variant).as_label(),
        "reason" => result.reason.as_str(),
    )
    .increment(1);
}

fn declared(value: &str) -> MetricLabel {
    MetricLabel::bounded(value.to_owned())
}
