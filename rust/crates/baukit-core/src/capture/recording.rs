use std::{
    future::Future,
    mem,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use jiff::Timestamp;
use serde_json::Value;

use crate::clock::{Clock, SystemClock};

tokio::task_local! {
    static CURRENT: RecordingHandle;
}

/// An outbound call before redaction.
///
/// It has no `Debug` because headers and bodies are not redacted yet.
#[derive(Clone)]
pub struct RawExchange {
    /// The request method.
    pub method: String,
    /// The request URL or path with its query.
    pub target: String,
    /// The request headers.
    pub request_headers: Vec<(String, String)>,
    /// The request body.
    pub request_body: Vec<u8>,
    /// The response status code.
    pub status: u16,
    /// The response headers.
    pub response_headers: Vec<(String, String)>,
    /// The response body.
    pub response_body: Vec<u8>,
    /// Time from sending the request to the end of the response body.
    pub duration: Duration,
}

/// An enqueued job before redaction.
///
/// It has no `Debug` because the payload is not redacted yet.
#[derive(Clone)]
pub struct RawJob {
    /// The job id the store returned.
    pub job_id: String,
    /// The job type.
    pub job_type: String,
    /// The payload.
    pub payload: Value,
}

/// What one captured request recorded besides its own exchange.
#[derive(Clone, Default)]
pub struct Recording {
    /// Egress calls in call order.
    pub egress: Vec<RawExchange>,
    /// Enqueued jobs in enqueue order.
    pub jobs: Vec<RawJob>,
    /// The subject the request acted for, as the service named it.
    pub subject: Option<String>,
    /// What each reading of a [`CapturedClock`] returned, in order.
    pub clock: Vec<Timestamp>,
}

/// A shared recording for one captured request.
#[derive(Clone, Default)]
pub struct RecordingHandle(Arc<Mutex<Recording>>);

impl RecordingHandle {
    /// Takes everything recorded so far and leaves the recording empty.
    #[must_use]
    pub fn take(&self) -> Recording {
        self.0
            .lock()
            .map(|mut recording| mem::take(&mut *recording))
            .unwrap_or_else(|poisoned| mem::take(&mut *poisoned.into_inner()))
    }

    fn update(&self, change: impl FnOnce(&mut Recording)) {
        match self.0.lock() {
            Ok(mut recording) => change(&mut recording),
            Err(poisoned) => change(&mut poisoned.into_inner()),
        }
    }
}

/// Runs `future` with `handle` as the current recording.
pub fn scope<F: Future>(handle: RecordingHandle, future: F) -> impl Future<Output = F::Output> {
    CURRENT.scope(handle, future)
}

/// Whether the current task runs inside a captured request.
#[must_use]
pub fn is_recording() -> bool {
    CURRENT.try_with(|_| ()).is_ok()
}

/// Appends an egress call to the current recording, if any.
pub fn record_egress(exchange: RawExchange) {
    with_current(|recording| recording.egress.push(exchange));
}

/// Appends an enqueued job to the current recording, if any.
pub fn record_job(job: RawJob) {
    with_current(|recording| recording.jobs.push(job));
}

/// Names the subject the current captured request acts for.
///
/// The capture layer stores only its keyed hash, which subject erasure uses
/// to find and delete the subject's cassettes.
pub fn record_subject(subject: &str) {
    with_current(|recording| recording.subject = Some(subject.to_owned()));
}

/// A [`Clock`] that adds each wall-clock reading to the current recording.
///
/// Give it to the app in place of the clock it wraps. Outside a captured
/// request it only passes the time through.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CapturedClock<C = SystemClock>(pub C);

impl<C: Clock> Clock for CapturedClock<C> {
    fn now(&self) -> Timestamp {
        let now = self.0.now();
        with_current(|recording| recording.clock.push(now));
        now
    }

    fn instant(&self) -> Instant {
        self.0.instant()
    }
}

fn with_current(change: impl FnOnce(&mut Recording)) {
    let _outside_capture = CURRENT.try_with(|handle| handle.update(change));
}
