//! A lease that emits a trace event after its commit, wired the way a
//! consumer crate such as `baukit-jobs` wires `baukit-trace`.

use std::future::Future;

#[cfg(feature = "trace-validation")]
use baukit_trace::trace_event;

#[cfg(not(feature = "trace-validation"))]
macro_rules! trace_event {
    ($($tokens:tt)*) => {};
}

#[derive(Debug, Default)]
pub struct Lease {
    holder: Option<String>,
    attempt: u32,
    #[cfg(feature = "trace-validation")]
    trace: baukit_trace::SelectedTraceSink,
}

impl Lease {
    #[cfg(feature = "trace-validation")]
    #[must_use]
    pub fn with_trace(trace: baukit_trace::SelectedTraceSink) -> Self {
        Self {
            holder: None,
            attempt: 0,
            trace,
        }
    }

    #[cfg(feature = "trace-validation")]
    #[must_use]
    pub fn trace(&self) -> &baukit_trace::SelectedTraceSink {
        &self.trace
    }

    #[must_use]
    pub fn holder(&self) -> Option<&str> {
        self.holder.as_deref()
    }

    /// Claims the lease for `worker` when it is free and `commit` succeeds.
    pub async fn claim(&mut self, worker: &str, commit: impl Future<Output = bool>) -> bool {
        if self.holder.is_some() || !commit.await {
            return false;
        }
        self.holder = Some(worker.to_owned());
        self.attempt = self.attempt.saturating_add(1);
        trace_event!(self.trace, model: "JobLease", node: worker, event: "Claim",
            args: { worker: worker },
            state: { attempt: self.attempt, locked_by: worker });
        true
    }
}
