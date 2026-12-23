//! Bucket bounds of every histogram that `/metrics` exposes as `_bucket` series.

use metrics_exporter_prometheus::{Matcher, PrometheusBuilder};

use crate::TelemetryError;

/// Histogram buckets in seconds applied to `http_request_duration_seconds`,
/// as required by telemetry-spec §2.1. `baukit-http` records the metric; this
/// crate owns the recorder and therefore the bucket configuration.
pub const HTTP_DURATION_BUCKETS: &[f64] = &[
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0,
];
/// Histogram buckets in seconds applied to
/// `db_pool_acquire_duration_seconds`. The low-millisecond boundaries make
/// ordinary pool contention visible while the upper boundaries cover timeout
/// configurations used by deployed services.
pub const DB_POOL_ACQUIRE_DURATION_BUCKETS: &[f64] = &[
    0.001, 0.0025, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];
/// Histogram buckets in seconds applied to `worker_job_duration_seconds`, as
/// required by telemetry-spec §2.4.
pub const WORKER_DURATION_BUCKETS: &[f64] = &[
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 300.0, 600.0,
];

/// A histogram's name and its bucket bounds.
pub(crate) type HistogramBuckets = (&'static str, &'static [f64]);

const METRIC_BUCKETS: [HistogramBuckets; 7] = [
    ("http_request_duration_seconds", HTTP_DURATION_BUCKETS),
    ("egress_request_duration_seconds", HTTP_DURATION_BUCKETS),
    ("mcp_request_duration_seconds", HTTP_DURATION_BUCKETS),
    (
        "mcp_authentication_policy_duration_seconds",
        HTTP_DURATION_BUCKETS,
    ),
    ("mcp_tool_duration_seconds", HTTP_DURATION_BUCKETS),
    (
        "db_pool_acquire_duration_seconds",
        DB_POOL_ACQUIRE_DURATION_BUCKETS,
    ),
    ("worker_job_duration_seconds", WORKER_DURATION_BUCKETS),
];

/// Baukit's histograms followed by the product's.
pub(crate) fn with_product_histograms(
    product: &[HistogramBuckets],
) -> Result<Vec<HistogramBuckets>, TelemetryError> {
    let mut histograms = METRIC_BUCKETS.to_vec();
    for &(metric, buckets) in product {
        if let Some(problem) = problem_of(metric, buckets, &histograms) {
            return Err(TelemetryError::InvalidHistogramBuckets { metric, problem });
        }
        histograms.push((metric, buckets));
    }
    Ok(histograms)
}

fn problem_of(
    metric: &str,
    buckets: &[f64],
    registered: &[HistogramBuckets],
) -> Option<&'static str> {
    if registered.iter().any(|(known, _)| *known == metric) {
        return Some("the metric already has buckets");
    }
    if !buckets.iter().all(|bound| bound.is_finite()) {
        return Some("every bound must be finite, the +Inf bucket is added on its own");
    }
    if !buckets.is_sorted_by(|lower, upper| lower < upper) {
        return Some("the bounds must ascend without duplicates");
    }
    None
}

pub(crate) fn prometheus_builder(
    histograms: &[HistogramBuckets],
) -> Result<PrometheusBuilder, TelemetryError> {
    histograms
        .iter()
        .try_fold(PrometheusBuilder::new(), |builder, &(metric, buckets)| {
            builder
                .set_buckets_for_metric(Matcher::Full(metric.to_owned()), buckets)
                .map_err(|_| TelemetryError::InvalidHistogramBuckets {
                    metric,
                    problem: "at least one bound is needed",
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problem(product: &[HistogramBuckets]) -> Option<String> {
        with_product_histograms(product)
            .and_then(|histograms| prometheus_builder(&histograms))
            .err()
            .map(|error| error.to_string())
    }

    #[test]
    fn ascending_product_buckets_are_accepted() {
        assert_eq!(problem(&[("shop_checkout_seconds", &[0.5, 2.0])]), None);
    }

    #[test]
    fn unusable_product_buckets_name_the_metric_and_the_problem() {
        let cases: [(&[HistogramBuckets], &str); 6] = [
            (&[("shop_a", &[])], "shop_a: at least one bound"),
            (&[("shop_a", &[1.0, 0.5])], "shop_a: the bounds must ascend"),
            (&[("shop_a", &[1.0, 1.0])], "shop_a: the bounds must ascend"),
            (
                &[("shop_a", &[1.0, f64::INFINITY])],
                "shop_a: every bound must be finite",
            ),
            (
                &[("shop_a", &[1.0]), ("shop_a", &[2.0])],
                "shop_a: the metric already has buckets",
            ),
            (
                &[("http_request_duration_seconds", &[1.0])],
                "http_request_duration_seconds: the metric already has buckets",
            ),
        ];
        for (product, expected) in cases {
            let message = problem(product).unwrap_or_default();
            assert!(
                message.contains(expected),
                "expected `{expected}` in `{message}`"
            );
        }
    }
}
