use baukit_core::clock::Clock;
use baukit_credential_vault::{
    RecordKey,
    managed::{KeyRingStore, PostgresKeyRingStore},
};
use baukit_jobs::{ClaimedJob, JobCancellation, JobError, JobHandler};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    ActivityArchive, ArchivedActivity, AuditArchiveError,
    activity_service::Wanted,
    postgres_request_work::{RequestTables, RequestWork},
    request_part::{PartPlace, seal_part},
};
use crate::{ActivityRequestState, ArchiveStore, activity::PART_ENTRIES};

/// The job type of [`ActivityRequestJob`].
pub const ACTIVITY_REQUEST_JOB_TYPE: &str = "activity.request";

pub(super) const MAX_ATTEMPTS: u32 = 5;
const REQUEST_FIELD: &str = "request";

pub(super) fn payload_of(request: Uuid) -> Value {
    json!({ REQUEST_FIELD: request })
}

fn request_in(payload: &Value) -> Option<Uuid> {
    payload.get(REQUEST_FIELD)?.as_str()?.parse().ok()
}

/// Tells an account that its archived activity is ready to read.
pub trait ActivityRequestNotice: Send + Sync + 'static {
    /// A crash can repeat the call for the same `request`. The notice must not name the entries or the period.
    fn ready(
        &self,
        account: Uuid,
        request: Uuid,
    ) -> impl Future<Output = Result<(), JobError>> + Send;
}

/// Collects the archived activity that an account asked for with
/// [`ActivityRequests::ask`](crate::ActivityRequests::ask).
///
/// Each attempt writes a result of its own and only one becomes the result of the request, so two workers or a
/// crash never mix two of them. When the last attempt fails, the request fails.
pub struct ActivityRequestJob<S, N, K = PostgresKeyRingStore, C = baukit_core::clock::SystemClock> {
    archive: ActivityArchive<S, K, C>,
    requests: RequestTables,
    notice: N,
}

impl<S, N, K, C> ActivityRequestJob<S, N, K, C>
where
    S: ArchiveStore + 'static,
    N: ActivityRequestNotice,
    K: KeyRingStore + 'static,
    C: Clock,
{
    /// # Errors
    ///
    /// [`AuditArchiveError::MissingMigration`] without the tables of the requests, and the errors of the database.
    pub async fn open(
        archive: ActivityArchive<S, K, C>,
        notice: N,
    ) -> Result<Self, AuditArchiveError> {
        let requests = RequestTables::open(archive.pool().clone()).await?;
        Ok(Self {
            archive,
            requests,
            notice,
        })
    }

    async fn run(&self, request: Uuid, cancellation: &JobCancellation) -> Result<(), JobError> {
        let Some(work) = self.requests.work_of(request).await.map_err(failed)? else {
            return Ok(());
        };
        match work.state {
            ActivityRequestState::Queued => {
                if !self.collect(request, &work, cancellation).await? {
                    return Ok(());
                }
            }
            ActivityRequestState::Ready { .. } if !work.notified => {}
            ActivityRequestState::Ready { .. } | ActivityRequestState::Expired => return Ok(()),
            ActivityRequestState::Failed => {
                return self.requests.fail(request).await.map_err(failed);
            }
        }
        self.notice.ready(work.account, request).await?;
        self.requests.record_notice(request).await.map_err(failed)
    }

    /// Whether this attempt made the result. It did not when the request is closed or the account erased.
    async fn collect(
        &self,
        request: Uuid,
        work: &RequestWork,
        cancellation: &JobCancellation,
    ) -> Result<bool, JobError> {
        let feed = work.feed;
        let Some(key) = self.archive.key_of(feed).await.map_err(failed)? else {
            return Ok(false);
        };
        let mut parts = Parts {
            requests: &self.requests,
            key,
            next: PartPlace {
                feed,
                request,
                result: Uuid::new_v4(),
                number: 0,
            },
            waiting: Vec::new(),
        };
        let mut before = None;
        loop {
            if cancellation.is_cancelled() {
                return Err(JobError::retryable("activity_request_cancelled"));
            }
            let wanted = Wanted::new(&work.period, self.archive.oldest(), before);
            let read = self
                .archive
                .stretch(feed, wanted, async || Ok(()))
                .await
                .map_err(failed)?;
            parts.waiting.extend(read.entries.into_values().rev());
            if !parts.store_full().await.map_err(failed)? {
                return Ok(false);
            }
            before = read.next;
            if before.is_none() {
                break;
            }
        }
        let result = parts.next.result;
        if !parts.store_rest().await.map_err(failed)? {
            return Ok(false);
        }
        self.requests.finish(request, result).await.map_err(failed)
    }
}

/// The parts of one attempt. Every method says whether the request was still open.
struct Parts<'a> {
    requests: &'a RequestTables,
    key: RecordKey,
    next: PartPlace,
    /// The entries that have no part yet, newest first.
    waiting: Vec<ArchivedActivity>,
}

impl Parts<'_> {
    async fn store_full(&mut self) -> Result<bool, AuditArchiveError> {
        while self.waiting.len() >= PART_ENTRIES {
            let part: Vec<_> = self.waiting.drain(..PART_ENTRIES).collect();
            if !self.store(&part).await? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// A result has a first part even without entries, so an empty one can be read too.
    async fn store_rest(mut self) -> Result<bool, AuditArchiveError> {
        if self.waiting.is_empty() && self.next.number > 0 {
            return Ok(true);
        }
        let part = std::mem::take(&mut self.waiting);
        self.store(&part).await
    }

    async fn store(&mut self, entries: &[ArchivedActivity]) -> Result<bool, AuditArchiveError> {
        let sealed = seal_part(self.next, &self.key, entries)?;
        let open = self.requests.store_part(self.next, &sealed).await?;
        self.next.number = self.next.number.saturating_add(1);
        Ok(open)
    }
}

fn failed(error: impl std::error::Error + 'static) -> JobError {
    JobError::retryable("activity_request_failed").log_cause(&error)
}

impl<S, N, K, C> JobHandler for ActivityRequestJob<S, N, K, C>
where
    S: ArchiveStore + 'static,
    N: ActivityRequestNotice,
    K: KeyRingStore + 'static,
    C: Clock,
{
    fn job_types(&self) -> &'static [&'static str] {
        &[ACTIVITY_REQUEST_JOB_TYPE]
    }

    async fn handle(
        &self,
        job: &ClaimedJob,
        cancellation: JobCancellation,
    ) -> Result<(), JobError> {
        let request = request_in(&job.payload)
            .ok_or_else(|| JobError::permanent("activity_request_unreadable"))?;
        let done = self.run(request, &cancellation).await;
        if done.is_err() && job.attempts >= job.max_attempts {
            self.requests.fail(request).await.map_err(failed)?;
        }
        done
    }
}

#[cfg(test)]
#[path = "request_job_tests.rs"]
mod tests;
