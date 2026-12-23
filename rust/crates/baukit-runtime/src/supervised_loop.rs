//! A background loop that records a heartbeat on every successful iteration.

use baukit_core::clock::{Clock as _, SystemClock};
use std::{fmt, future::Future, time::Duration};

use thiserror::Error;
use tokio::time::MissedTickBehavior;
use tracing::Instrument as _;

use crate::ShutdownToken;

const LAST_SUCCESS_METRIC: &str = "background_loop_last_success_timestamp_seconds";
const STARTED_METRIC: &str = "background_loop_started_timestamp_seconds";
const INTERVAL_METRIC: &str = "background_loop_interval_seconds";
const MAX_IDENTIFIER_BYTES: usize = 64;

/// What [`supervised_loop`] runs: the loop name and the interval.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LoopSpec {
    pub(crate) name: &'static str,
    pub(crate) interval: Duration,
}

/// A [`LoopSpec`] that cannot label a metric or run.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum LoopSpecError {
    /// The name is not lowercase snake case of at most 64 bytes.
    #[error("loop name must be lowercase snake case of at most 64 bytes")]
    InvalidIdentifier,
    /// The interval is zero.
    #[error("loop interval must be greater than zero")]
    ZeroInterval,
}

impl LoopSpec {
    /// Describes a loop whose heartbeat is
    /// `background_loop_last_success_timestamp_seconds{loop="<name>"}`.
    ///
    /// # Errors
    ///
    /// [`LoopSpecError::InvalidIdentifier`] when the name is not lowercase snake case,
    /// and [`LoopSpecError::ZeroInterval`] for a zero interval.
    pub fn new(name: &'static str, interval: Duration) -> Result<Self, LoopSpecError> {
        if !is_identifier(name) {
            return Err(LoopSpecError::InvalidIdentifier);
        }
        if interval.is_zero() {
            return Err(LoopSpecError::ZeroInterval);
        }
        Ok(Self { name, interval })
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
/// The first iteration starts at once. Each iteration runs in a `loop iteration` span that
/// starts a new trace, also when the caller is in a span of its own. A success sets the
/// heartbeat gauge to the current Unix time. The loop also exports its start as
/// `background_loop_started_timestamp_seconds` and its interval as
/// `background_loop_interval_seconds`, so one alert finds a stuck loop and a loop that never
/// succeeded, whatever its interval. A failure logs a `warn` line with the loop name; the error
/// text goes to `debug`. An iteration in progress when shutdown begins runs to completion, then
/// the loop returns.
pub async fn supervised_loop<F, Fut, E>(spec: LoopSpec, shutdown: &ShutdownToken, mut body: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<(), E>>,
    E: fmt::Display,
{
    record_start(&spec);
    let mut ticker = tokio::time::interval(spec.interval);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            () = shutdown.cancelled() => break,
            _ = ticker.tick() => {}
        }
        let span = tracing::info_span!(parent: None, "loop iteration", loop_name = spec.name);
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

fn record_start(spec: &LoopSpec) {
    metrics::describe_gauge!(
        LAST_SUCCESS_METRIC,
        metrics::Unit::Seconds,
        "Unix time of the last successful loop iteration"
    );
    metrics::describe_gauge!(
        STARTED_METRIC,
        metrics::Unit::Seconds,
        "Unix time of the loop's start"
    );
    metrics::describe_gauge!(
        INTERVAL_METRIC,
        metrics::Unit::Seconds,
        "Time between two loop iterations"
    );
    metrics::gauge!(INTERVAL_METRIC, "loop" => baukit_telemetry::MetricLabel::fixed(spec.name).as_label())
        .set(spec.interval.as_secs_f64());
    if let Some(now) = unix_seconds() {
        metrics::gauge!(STARTED_METRIC, "loop" => baukit_telemetry::MetricLabel::fixed(spec.name).as_label())
            .set(now);
    }
}

fn record_success(spec: &LoopSpec) {
    if let Some(now) = unix_seconds() {
        metrics::gauge!(LAST_SUCCESS_METRIC, "loop" => baukit_telemetry::MetricLabel::fixed(spec.name).as_label())
            .set(now);
    }
}

fn unix_seconds() -> Option<f64> {
    Duration::try_from(SystemClock.now().as_duration())
        .ok()
        .map(|now| now.as_secs_f64())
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
            LoopSpec::new("Sweep", second),
            Err(LoopSpecError::InvalidIdentifier)
        );
        assert_eq!(
            LoopSpec::new("sweep-1", second),
            Err(LoopSpecError::InvalidIdentifier)
        );
        assert_eq!(
            LoopSpec::new("sweep", Duration::ZERO),
            Err(LoopSpecError::ZeroInterval)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn heartbeat_follows_successes_and_the_loop_stops_on_shutdown() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let shutdown = ShutdownToken::new(Duration::from_secs(5));
        let runs = Arc::new(AtomicUsize::new(0));
        let spec = LoopSpec::new("sweep", Duration::from_secs(10)).expect("spec");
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
            .filter(|(key, ..)| key.key().name() == LAST_SUCCESS_METRIC)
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
    async fn each_iteration_gets_its_own_trace_inside_a_span_that_never_ends() {
        let capture = baukit_telemetry::testing::TraceCapture::install();
        let shutdown = ShutdownToken::new(Duration::from_secs(5));
        let spec = LoopSpec::new("sweep", Duration::from_secs(10)).expect("spec");
        let mut runs = 0;
        let caller = tracing::info_span!("caller");
        supervised_loop(spec, &shutdown, || {
            runs += 1;
            if runs == 3 {
                shutdown.trigger();
            }
            async {
                drop(tracing::info_span!("work").entered());
                Ok::<(), &str>(())
            }
        })
        .instrument(caller)
        .await;
        let spans = capture.finished_spans();
        let traces = |name: &str| -> Vec<_> {
            spans
                .iter()
                .filter(|span| span.name == name)
                .map(|span| span.span_context.trace_id())
                .collect()
        };
        let iterations = traces("loop iteration");
        let distinct: std::collections::HashSet<_> =
            iterations.iter().copied().chain(traces("caller")).collect();
        assert_eq!((iterations.len(), distinct.len()), (3, 4));
        assert_eq!(traces("work"), iterations);
    }

    #[tokio::test(start_paused = true)]
    async fn a_loop_that_never_succeeds_shows_its_start_and_interval_and_no_heartbeat() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let shutdown = ShutdownToken::new(Duration::from_secs(5));
        let trigger = shutdown.clone();
        let spec = LoopSpec::new("sweep", Duration::from_secs(90)).expect("spec");
        supervised_loop(spec, &shutdown, move || {
            trigger.trigger();
            async { Err("always fails") }
        })
        .await;
        let shown: std::collections::BTreeMap<_, _> = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .map(|(key, _, _, value)| (key.key().to_string(), value))
            .collect();
        let gauge = |name: &str| match shown.get(&format!("Key({name}, [loop = sweep])")) {
            Some(DebugValue::Gauge(value)) => Some(value.into_inner()),
            _ => None,
        };
        assert_eq!(gauge("background_loop_interval_seconds"), Some(90.0));
        assert!(gauge("background_loop_started_timestamp_seconds") > Some(1_000_000_000.0));
        assert_eq!(
            gauge("background_loop_last_success_timestamp_seconds"),
            None
        );
    }
}
