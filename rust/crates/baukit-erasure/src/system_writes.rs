use std::future::Future;

use baukit_jobs::{ClaimedJob, JobCancellation, JobError, JobHandler};

use crate::with_system_writes;

/// A [`JobHandler`] that runs every job of `H` in [`with_system_writes`].
///
/// A job has no account session, so a repository that opens its writes with
/// [`begin_fenced_write`](crate::begin_fenced_write) fails in it with
/// [`ErasureError::NoWriteFence`](crate::ErasureError::NoWriteFence). Give a
/// [`WorkerRunner`](baukit_jobs::WorkerRunner) this handler instead of `H`.
///
/// A job that writes for a person who may be erased still opens its write with
/// [`PostgresErasureStore::begin_guarded_write`](crate::PostgresErasureStore::begin_guarded_write),
/// because this scope checks no fence.
#[derive(Clone, Debug)]
pub struct SystemWrites<H> {
    handler: H,
}

impl<H> SystemWrites<H> {
    /// Wraps `handler`.
    pub const fn new(handler: H) -> Self {
        Self { handler }
    }
}

impl<H: JobHandler> JobHandler for SystemWrites<H> {
    fn job_types(&self) -> &'static [&'static str] {
        self.handler.job_types()
    }

    fn finishes_despite_cancellation(&self, job_type: &str) -> bool {
        self.handler.finishes_despite_cancellation(job_type)
    }

    fn handle<'a>(
        &'a self,
        job: &'a ClaimedJob,
        cancellation: JobCancellation,
    ) -> impl Future<Output = Result<(), JobError>> + Send {
        with_system_writes(self.handler.handle(job, cancellation))
    }
}
