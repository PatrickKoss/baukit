//! The loop that picks up rotated secret files and reports what it found.

use std::{
    sync::{Mutex, PoisonError},
    time::Duration,
};

use baukit_config::{PollOutcome, RejectReason, SecretReloader};
use baukit_core::clock::{Clock as _, SystemClock};
use baukit_telemetry::MetricLabel;
use tokio::task::spawn_blocking;

use crate::join_failure;
use crate::{LoopSpec, ShutdownToken, supervised_loop};

const SECRET_RELOAD: LoopSpec = LoopSpec {
    name: "secret_reload",
    interval: Duration::from_secs(10),
};

const RELOADS_METRIC: &str = "secret_reloads_total";
const REJECTED_METRIC: &str = "secret_reload_rejected";
const LAST_SUCCESS_METRIC: &str = "secret_reload_last_success_timestamp_seconds";
const CHANGED: MetricLabel = MetricLabel::fixed("changed");
const REJECTED: MetricLabel = MetricLabel::fixed("rejected");

/// Polls the secret files every 10 seconds until `shutdown` is triggered.
///
/// Take the reloader from `ConfigLoader::load_reloadable`. Each poll does its file I/O on a
/// blocking thread. The names of the files that reload are logged once at startup, also when
/// there are none.
///
/// When a poll rejects the files, the process keeps the old values and stays ready. The first
/// rejected poll logs a `warn` line and adds one to `secret_reloads_total{outcome="rejected"}`,
/// and so does a later one with another reason. `secret_reload_rejected` is `1` until the files
/// are good again. The loop's heartbeat continues, because the loop itself works.
///
/// ```no_run
/// use baukit_config::SecretReloader;
/// use baukit_runtime::{RestartPolicy, ShutdownToken, TaskSupervisor, reload_secrets};
///
/// # fn run(reloader: SecretReloader, shutdown: ShutdownToken, mut workers: TaskSupervisor) {
/// workers.spawn("secret-reload", RestartPolicy::Restart { max_restarts: 3 }, move || {
///     let (reloader, shutdown) = (reloader.clone(), shutdown.child_token());
///     async move { reload_secrets(reloader, &shutdown).await }
/// });
/// # }
/// ```
pub async fn reload_secrets(reloader: SecretReloader, shutdown: &ShutdownToken) {
    describe_metrics();
    log_watched(&reloader.secret_names());
    let incident = Mutex::new(Incident::default());
    supervised_loop(SECRET_RELOAD, shutdown, || async {
        let reloader = reloader.clone();
        let outcome = spawn_blocking(move || reloader.poll())
            .await
            .map_err(|error| join_failure(&error))?;
        incident
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .record(outcome);
        Ok::<(), &'static str>(())
    })
    .await;
}

fn describe_metrics() {
    metrics::describe_counter!(
        RELOADS_METRIC,
        "Secret reloads by outcome; a rejected one counts once per reason"
    );
    metrics::describe_gauge!(
        REJECTED_METRIC,
        "Whether the last poll rejected the secret files"
    );
    metrics::describe_gauge!(
        LAST_SUCCESS_METRIC,
        metrics::Unit::Seconds,
        "Unix time of the last poll that found usable secret files"
    );
    for outcome in [CHANGED, REJECTED] {
        metrics::counter!(RELOADS_METRIC, "outcome" => outcome.as_label()).increment(0);
    }
}

fn log_watched(names: &[String]) {
    if names.is_empty() {
        tracing::info!("no secret reloads: the configuration has no LiveSecret field with a file");
    } else {
        tracing::info!(files = names.join(", "), "watching secret files");
    }
}

/// The reason of the last poll when that poll rejected the files.
#[derive(Default)]
struct Incident(Option<RejectReason>);

impl Incident {
    fn record(&mut self, outcome: PollOutcome) {
        match outcome {
            PollOutcome::Rejected(reason) => self.reject(reason),
            PollOutcome::Changed(names) => {
                metrics::counter!(RELOADS_METRIC, "outcome" => CHANGED.as_label()).increment(1);
                tracing::info!(files = names.join(", "), "secrets reloaded");
                self.accept();
            }
            PollOutcome::Unchanged => self.accept(),
        }
    }

    fn reject(&mut self, reason: RejectReason) {
        metrics::gauge!(REJECTED_METRIC).set(1.0);
        if self.0.as_ref() == Some(&reason) {
            return;
        }
        metrics::counter!(RELOADS_METRIC, "outcome" => REJECTED.as_label()).increment(1);
        tracing::warn!(%reason, "secret reload rejected, the old values stay in use");
        self.0 = Some(reason);
    }

    fn accept(&mut self) {
        metrics::gauge!(REJECTED_METRIC).set(0.0);
        if let Ok(now) = Duration::try_from(SystemClock.now().as_duration()) {
            metrics::gauge!(LAST_SUCCESS_METRIC).set(now.as_secs_f64());
        }
        if self.0.take().is_some() {
            tracing::info!("secret reload recovered, the files are usable again");
        }
    }
}

#[cfg(test)]
#[path = "tests_secret_reload.rs"]
mod tests;
