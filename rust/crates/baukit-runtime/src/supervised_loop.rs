//! A background loop that records a heartbeat on every successful iteration.

use std::{
    fmt,
    future::Future,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use thiserror::Error;
use tokio::time::MissedTickBehavior;
use tracing::Instrument as _;

use crate::ShutdownToken;

const HEARTBEAT_SUFFIX: &str = "_loop_last_success_timestamp_seconds";
const MAX_IDENTIFIER_BYTES: usize = 64;

/// What [`supervised_loop`] runs: the metric prefix, the loop name and the interval.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LoopSpec {
    metric: String,
    name: &'static str,
    interval: Duration,
}

/// A [`LoopSpec`] that cannot name a metric or run.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum LoopSpecError {
    /// The prefix or name is not lowercase snake case of at most 64 bytes.
    #[error("loop metric prefix and name must be lowercase snake case of at most 64 bytes")]
    InvalidIdentifier,
    /// The interval is zero.
    #[error("loop interval must be greater than zero")]
    ZeroInterval,
}

impl LoopSpec {
    /// Describes a loop whose heartbeat is
    /// `<metric_prefix>_loop_last_success_timestamp_seconds{loop="<name>"}`.
    ///
    /// `metric_prefix` is the product prefix from the product metric allowlist.
    ///
    /// # Errors
    ///
    /// [`LoopSpecError::InvalidIdentifier`] when the prefix or name is not lowercase snake
    /// case, and [`LoopSpecError::ZeroInterval`] for a zero interval.
    pub fn new(
        metric_prefix: &str,
        name: &'static str,
        interval: Duration,
    ) -> Result<Self, LoopSpecError> {
        if !is_identifier(metric_prefix) || !is_identifier(name) {
            return Err(LoopSpecError::InvalidIdentifier);
        }
        if interval.is_zero() {
            return Err(LoopSpecError::ZeroInterval);
        }
        Ok(Self {
            metric: format!("{metric_prefix}{HEARTBEAT_SUFFIX}"),
            name,
            interval,
        })
    }

    /// The heartbeat gauge name.
    #[must_use]
    pub fn metric_name(&self) -> &str {
        &self.metric
    }
}

fn is_identifier(value: &str) -> bool {
    value.len() <= MAX_IDENTIFIER_BYTES
        && value.starts_with(|c: char| c.is_ascii_lowercase())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

/// Runs `body` every `spec.interval` until `shutdown` is triggered.
///
/// The first iteration starts at once. Each iteration runs in a `loop iteration` span. A
/// success sets the heartbeat gauge to the current Unix time, so an alert on its age finds a
/// stuck loop. A failure logs a `warn` line with the loop name; the error text goes to
/// `debug`. An iteration in progress when shutdown begins runs to completion, then the loop
/// returns.
pub async fn supervised_loop<F, Fut, E>(spec: LoopSpec, shutdown: &ShutdownToken, mut body: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<(), E>>,
    E: fmt::Display,
{
    metrics::describe_gauge!(
        spec.metric.clone(),
        metrics::Unit::Seconds,
        "Unix time of the last successful loop iteration"
    );
    let mut ticker = tokio::time::interval(spec.interval);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            () = shutdown.cancelled() => break,
            _ = ticker.tick() => {}
        }
        let span = tracing::info_span!("loop iteration", loop_name = spec.name);
        match body().instrument(span.clone()).await {
            Ok(()) => record_success(&spec),
            Err(error) => span.in_scope(|| {
                tracing::warn!(loop_name = spec.name, "background loop iteration failed");
                tracing::debug!(loop_name = spec.name, %error, "background loop error detail");
            }),
        }
    }
    tracing::info!(loop_name = spec.name, "background loop stopped");
}

fn record_success(spec: &LoopSpec) {
    let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) else {
        return;
    };
    metrics::gauge!(spec.metric.clone(), "loop" => baukit_telemetry::MetricLabel::fixed(spec.name).as_label()).set(now.as_secs_f64());
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use metrics_util::debugging::{DebugValue, DebuggingRecorder};

    use super::*;

    #[test]
    fn spec_rejects_unbounded_names_and_zero_intervals() {
        let second = Duration::from_secs(1);
        assert_eq!(
            LoopSpec::new("Orders", "sweep", second),
            Err(LoopSpecError::InvalidIdentifier)
        );
        assert_eq!(
            LoopSpec::new("orders", "sweep-1", second),
            Err(LoopSpecError::InvalidIdentifier)
        );
        assert_eq!(
            LoopSpec::new("orders", "sweep", Duration::ZERO),
            Err(LoopSpecError::ZeroInterval)
        );
        let spec = LoopSpec::new("orders", "sweep", second).expect("valid spec");
        assert_eq!(
            spec.metric_name(),
            "orders_loop_last_success_timestamp_seconds"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn heartbeat_follows_successes_and_the_loop_stops_on_shutdown() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let shutdown = ShutdownToken::new(Duration::from_secs(5));
        let runs = Arc::new(AtomicUsize::new(0));
        let spec = LoopSpec::new("orders", "sweep", Duration::from_secs(10)).expect("spec");
        let body_runs = Arc::clone(&runs);
        let trigger = shutdown.clone();
        supervised_loop(spec, &shutdown, move || {
            let run = body_runs.fetch_add(1, Ordering::SeqCst);
            let trigger = trigger.clone();
            async move {
                match run {
                    0 => Err("first run fails"),
                    1 => Ok(()),
                    _ => {
                        trigger.trigger();
                        Ok(())
                    }
                }
            }
        })
        .await;
        assert_eq!(runs.load(Ordering::SeqCst), 3);
        let heartbeats: Vec<_> = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter(|(key, ..)| key.key().name() == "orders_loop_last_success_timestamp_seconds")
            .collect();
        let [(key, _, _, DebugValue::Gauge(value))] = heartbeats.as_slice() else {
            panic!("expected one heartbeat gauge, got {heartbeats:?}");
        };
        let labels: Vec<_> = key
            .key()
            .labels()
            .map(|label| (label.key(), label.value()))
            .collect();
        assert_eq!(labels, vec![("loop", "sweep")]);
        assert!(value.into_inner() > 0.0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failing_loop_records_no_heartbeat() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let shutdown = ShutdownToken::new(Duration::from_secs(5));
        let trigger = shutdown.clone();
        let spec = LoopSpec::new("orders", "sweep", Duration::from_secs(1)).expect("spec");
        supervised_loop(spec, &shutdown, move || {
            trigger.trigger();
            async { Err("always fails") }
        })
        .await;
        assert!(
            snapshotter
                .snapshot()
                .into_vec()
                .iter()
                .all(|(key, ..)| key.key().name() != "orders_loop_last_success_timestamp_seconds")
        );
    }
}
