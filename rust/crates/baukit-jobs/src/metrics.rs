use std::time::Duration;

use baukit_telemetry::{MetricLabel, metrics};

use crate::QueueDepth;

const UNKNOWN_JOB: &str = "unknown";

/// How an attempt settled, the `outcome` label of `worker_job_runs_total`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Success,
    Failure,
    Retry,
    Cancelled,
}

impl Outcome {
    const ALL: [Self; 4] = [Self::Success, Self::Failure, Self::Retry, Self::Cancelled];

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failure => "failure",
            Self::Retry => "retry",
            Self::Cancelled => "cancelled",
        }
    }
}

/// The `status` label of `worker_queue_depth`.
#[derive(Debug, Clone, Copy)]
enum DepthStatus {
    Pending,
    Running,
    Failed,
}

impl DepthStatus {
    const ALL: [Self; 3] = [Self::Pending, Self::Running, Self::Failed];

    const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Failed => "failed",
        }
    }
}

pub(crate) fn initialize(job_types: &'static [&'static str], queue: &'static str) {
    metrics::describe_counter!("worker_job_runs_total", "Completed worker job attempts");
    metrics::describe_histogram!(
        "worker_job_duration_seconds",
        "Duration of worker job attempts in seconds"
    );
    metrics::describe_gauge!(
        "worker_queue_oldest_age_seconds",
        "Time the oldest claimable pending job has waited since its run_after, in seconds"
    );
    metrics::describe_gauge!(
        "worker_queue_depth",
        "Outbox rows of the runner's job types by status"
    );
    metrics::describe_counter!(
        "worker_lease_expired_total",
        "Attempts whose lease was lost before the outcome was recorded"
    );
    metrics::describe_counter!("worker_job_deferrals_total", "Deferred job outcomes");

    for job in job_types.iter().copied().chain([UNKNOWN_JOB]) {
        let job = MetricLabel::fixed(job);
        for outcome in Outcome::ALL {
            metrics::counter!(
                "worker_job_runs_total",
                "job_kind" => job.as_label(),
                "outcome" => outcome.as_str()
            )
            .increment(0);
        }
        let _histogram =
            metrics::histogram!("worker_job_duration_seconds", "job_kind" => job.as_label());
        metrics::counter!("worker_job_deferrals_total", "job_kind" => job.as_label()).increment(0);
    }
    let queue_label = MetricLabel::fixed(queue);
    metrics::gauge!("worker_queue_oldest_age_seconds", "queue" => queue_label.as_label()).set(0.0);
    set_queue_depth(queue, QueueDepth::default());
    metrics::counter!("worker_lease_expired_total", "queue" => queue_label.as_label()).increment(0);
}

pub(crate) fn set_queue_depth(queue: &'static str, depth: QueueDepth) {
    let counts = [depth.pending, depth.running, depth.failed];
    let queue = MetricLabel::fixed(queue);
    for (status, count) in DepthStatus::ALL.into_iter().zip(counts) {
        metrics::gauge!(
            "worker_queue_depth",
            "queue" => queue.as_label(),
            "status" => status.as_str()
        )
        .set(gauge_value(count));
    }
}

pub(crate) fn record_lease_expired(queue: &'static str) {
    let queue = MetricLabel::fixed(queue);
    metrics::counter!("worker_lease_expired_total", "queue" => queue.as_label()).increment(1);
}

pub(crate) fn record_deferral(job_type: &str, known_job_types: &'static [&'static str]) {
    let job = known_label(job_type, known_job_types);
    metrics::counter!("worker_job_deferrals_total", "job_kind" => job.as_label()).increment(1);
}

fn gauge_value(count: u64) -> f64 {
    u32::try_from(count).map_or(f64::from(u32::MAX), f64::from)
}

fn known_label(job_type: &str, known_job_types: &'static [&'static str]) -> MetricLabel {
    MetricLabel::fixed(
        known_job_types
            .iter()
            .copied()
            .find(|known| *known == job_type)
            .unwrap_or(UNKNOWN_JOB),
    )
}

pub(crate) fn set_queue_age(queue: &'static str, age: Duration) {
    let queue = MetricLabel::fixed(queue);
    metrics::gauge!("worker_queue_oldest_age_seconds", "queue" => queue.as_label())
        .set(age.as_secs_f64());
}

pub(crate) fn record(
    job_type: &str,
    known_job_types: &'static [&'static str],
    outcome: Outcome,
    duration: Duration,
) {
    let job = known_label(job_type, known_job_types);
    metrics::counter!(
        "worker_job_runs_total",
        "job_kind" => job.as_label(),
        "outcome" => outcome.as_str()
    )
    .increment(1);
    metrics::histogram!("worker_job_duration_seconds", "job_kind" => job.as_label())
        .record(duration.as_secs_f64());
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use metrics_util::debugging::{DebugValue, DebuggingRecorder};

    use super::*;

    #[test]
    fn worker_metric_names_labels_and_zero_values_match_the_spec() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _guard = metrics::set_default_local_recorder(&recorder);
        initialize(&["sync"], "primary");

        let snapshot = snapshotter.snapshot().into_vec();
        let mut outcomes = BTreeSet::new();
        let mut saw_empty_histogram = false;
        let mut saw_queue_gauge = false;
        for (key, _, _, value) in snapshot {
            let labels = key
                .key()
                .labels()
                .map(|label| (label.key(), label.value()))
                .collect::<Vec<_>>();
            match key.key().name() {
                "worker_job_runs_total" if labels.contains(&("job_kind", "sync")) => {
                    assert_eq!(value, DebugValue::Counter(0));
                    assert_eq!(labels.len(), 2);
                    outcomes.extend(
                        labels
                            .iter()
                            .filter(|(key, _)| *key == "outcome")
                            .map(|(_, value)| (*value).to_owned()),
                    );
                }
                "worker_job_duration_seconds" if labels == [("job_kind", "sync")] => {
                    assert_eq!(value, DebugValue::Histogram(Vec::new()));
                    saw_empty_histogram = true;
                }
                "worker_queue_oldest_age_seconds" if labels == [("queue", "primary")] => {
                    assert_eq!(value, DebugValue::Gauge(0.0.into()));
                    saw_queue_gauge = true;
                }
                _ => {}
            }
        }
        assert_eq!(
            outcomes,
            BTreeSet::from(["success", "failure", "retry", "cancelled"].map(str::to_owned))
        );
        assert!(saw_empty_histogram);
        assert!(saw_queue_gauge);
    }

    #[test]
    fn registering_again_keeps_recorded_counts() {
        let recorder = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || {
            initialize(&["job"], "queue");
            record_lease_expired("queue");
            initialize(&["job"], "queue");
        });
        let total: u64 = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter_map(|(key, _, _, value)| match value {
                metrics_util::debugging::DebugValue::Counter(count)
                    if key.key().name() == "worker_lease_expired_total" =>
                {
                    Some(count)
                }
                _ => None,
            })
            .sum();
        assert_eq!(total, 1);
    }
}
