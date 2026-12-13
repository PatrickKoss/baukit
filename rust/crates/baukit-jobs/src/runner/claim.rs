use tokio::task::{JoinError, JoinHandle};

use crate::{ClaimedJob, StoreError};

pub(super) type ClaimTask = JoinHandle<Result<Option<ClaimedJob>, StoreError>>;
type ClaimResult = Result<Result<Option<ClaimedJob>, StoreError>, JoinError>;

/// The runner loop's only claim in flight.
///
/// A claim can commit after the loop stopped waiting for it. The job it leased is in its result,
/// so the result stays here until the loop takes it. Dropping any of the futures keeps the claim.
#[derive(Default)]
pub(super) struct ClaimInFlight {
    task: Option<ClaimTask>,
    result: Option<ClaimResult>,
}

impl ClaimInFlight {
    /// Takes the result of the claim in flight, or of a new one when there is none.
    pub(super) async fn take_or_spawn(&mut self, spawn: impl FnOnce() -> ClaimTask) -> ClaimResult {
        if let Some(result) = self.result.take() {
            return result;
        }
        let result = self.task.get_or_insert_with(spawn).await;
        self.task = None;
        result
    }

    /// Takes the result of the claim in flight, or `None` when there is none.
    pub(super) async fn take(&mut self) -> Option<ClaimResult> {
        if self.task.is_some() {
            self.finished().await;
        }
        self.result.take()
    }

    /// Waits until the claim in flight has a result to take. Pending when there is no claim.
    pub(super) async fn finished(&mut self) {
        if self.result.is_some() {
            return;
        }
        let Some(task) = &mut self.task else {
            return std::future::pending().await;
        };
        self.result = Some(task.await);
        self.task = None;
    }

    pub(super) fn is_finished(&self) -> bool {
        self.result.is_some() || self.task.as_ref().is_some_and(JoinHandle::is_finished)
    }
}
