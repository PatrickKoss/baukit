use std::fmt;

use opentelemetry::Value;
use opentelemetry_sdk::trace::SpanData;

const JOB_RUNS: &str = "worker_job_runs_total";

/// Job kinds that ran without leaving their metric or span.
#[derive(Debug, Eq, PartialEq, thiserror::Error)]
pub struct JobObservabilityError {
    /// One entry per missing signal.
    pub violations: Vec<String>,
}

impl fmt::Display for JobObservabilityError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(formatter, "job observability failed:")?;
        for violation in &self.violations {
            writeln!(formatter, "- {violation}")?;
        }
        Ok(())
    }
}

/// Checks that every registered job kind ran observably.
///
/// Run one job of each kind first. For each kind in `job_kinds` (pass
/// `JobHandler::job_types()`), `metrics` (a Prometheus text scrape) must hold a
/// `worker_job_runs_total` sample with that `job_kind` and a value above zero,
/// and `spans` must hold a `job {kind}` span with the `job_kind` attribute.
/// The runner registers zero-valued series at startup, so a zero sample does
/// not count as a run.
///
/// # Errors
///
/// Returns every kind that missed its metric or span, or a violation when
/// `job_kinds` is empty.
pub fn check_job_observability(
    job_kinds: &[&str],
    spans: &[SpanData],
    metrics: &str,
) -> Result<(), JobObservabilityError> {
    let mut violations = Vec::new();
    if job_kinds.is_empty() {
        violations.push("no job kinds were given".to_owned());
    }
    for kind in job_kinds {
        if runs_recorded(metrics, kind) == 0.0 {
            violations.push(format!("`{JOB_RUNS}` has no run of job kind `{kind}`"));
        }
        let span_name = format!("job {kind}");
        let has_span = spans.iter().any(|span| {
            span.name == span_name
                && span.attributes.iter().any(|attribute| {
                    attribute.key.as_str() == "job_kind"
                        && attribute.value == Value::from((*kind).to_owned())
                })
        });
        if !has_span {
            violations.push(format!(
                "no `{span_name}` span with `job_kind` was exported"
            ));
        }
    }
    if violations.is_empty() {
        Ok(())
    } else {
        Err(JobObservabilityError { violations })
    }
}

/// Panics with every violation [`check_job_observability`] finds.
pub fn assert_job_observability(job_kinds: &[&str], spans: &[SpanData], metrics: &str) {
    if let Err(error) = check_job_observability(job_kinds, spans, metrics) {
        panic!("{error}");
    }
}

fn runs_recorded(metrics: &str, kind: &str) -> f64 {
    let label = format!("job_kind=\"{kind}\"");
    metrics
        .lines()
        .filter_map(|line| line.strip_prefix(JOB_RUNS)?.strip_prefix('{'))
        .filter_map(|rest| rest.split_once('}'))
        .filter(|(labels, _)| labels.split(',').any(|pair| pair == label))
        .filter_map(|(_, value)| value.trim().parse::<f64>().ok())
        .sum()
}

#[cfg(test)]
mod tests {
    use baukit_telemetry::testing::TraceCapture;

    use super::*;

    const METRICS: &str = "\
# TYPE worker_job_runs_total counter
worker_job_runs_total{job_kind=\"item.created\",outcome=\"success\"} 1
worker_job_runs_total{job_kind=\"retention.purge\",outcome=\"success\"} 0
worker_job_runs_total{job_kind=\"retention.purge\",outcome=\"failure\"} 0
";

    fn job_spans(kinds: &[&str]) -> Vec<SpanData> {
        let capture = TraceCapture::install();
        for kind in kinds {
            let span = tracing::info_span!(
                parent: None,
                "job",
                otel.name = %format!("job {kind}"),
                job_kind = %kind,
            );
            drop(span);
        }
        capture.finished_spans()
    }

    #[test]
    fn a_kind_with_a_run_and_a_span_passes() {
        let spans = job_spans(&["item.created"]);
        assert_eq!(
            check_job_observability(&["item.created"], &spans, METRICS),
            Ok(())
        );
    }

    #[test]
    fn a_kind_with_only_the_zero_series_fails() {
        let spans = job_spans(&["item.created", "retention.purge"]);
        let error = check_job_observability(&["item.created", "retention.purge"], &spans, METRICS);
        assert_eq!(
            error.err().map(|error| error.violations),
            Some(vec![
                "`worker_job_runs_total` has no run of job kind `retention.purge`".to_owned()
            ])
        );
    }

    #[test]
    fn a_kind_without_a_span_fails() {
        let spans = job_spans(&[]);
        let error = check_job_observability(&["item.created"], &spans, METRICS);
        assert_eq!(
            error.err().map(|error| error.violations),
            Some(vec![
                "no `job item.created` span with `job_kind` was exported".to_owned()
            ])
        );
    }

    #[test]
    fn no_kinds_fails() {
        assert!(check_job_observability(&[], &[], METRICS).is_err());
    }

    #[test]
    fn a_label_prefix_is_not_a_match() {
        let metrics = "worker_job_runs_total{job_kind=\"item.created.v2\",outcome=\"success\"} 3\n";
        assert_eq!(runs_recorded(metrics, "item.created"), 0.0);
        assert_eq!(runs_recorded(metrics, "item.created.v2"), 3.0);
    }
}
