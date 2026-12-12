use baukit_core::capture::{RawJob, is_recording, record_job};

use crate::EnqueueOutcome;

/// Records the payload of a job a captured request created, by job id.
///
/// A deduplicated enqueue that returned an existing job records nothing.
/// Outside a captured request this does nothing.
pub(crate) fn snapshot(outcome: EnqueueOutcome) -> EnqueueOutcome {
    if outcome.created && is_recording() {
        record_job(RawJob {
            job_id: outcome.job.id.to_string(),
            job_type: outcome.job.job_type.clone(),
            payload: outcome.job.payload.clone(),
        });
    }
    outcome
}

#[cfg(test)]
mod tests {
    use baukit_core::capture::{RecordingHandle, scope};
    use serde_json::json;

    use crate::{JobStore as _, MemoryJobStore, NewJob};

    fn keyed_job(key: &str) -> NewJob {
        let mut job = NewJob::new("notify", json!({"kind": "welcome", "to": "user-7"}), 3);
        job.idempotency_key = Some(key.to_owned());
        job
    }

    #[tokio::test]
    async fn a_captured_enqueue_records_the_payload_by_job_id() {
        let store = MemoryJobStore::new();
        let handle = RecordingHandle::default();
        let (first, duplicate) = scope(handle.clone(), async {
            let first = store.enqueue(keyed_job("k")).await.expect("enqueues");
            let duplicate = store.enqueue(keyed_job("k")).await.expect("deduplicates");
            (first, duplicate)
        })
        .await;
        assert!(first.created && !duplicate.created);
        let jobs = handle.take().jobs;
        assert_eq!(jobs.len(), 1, "a deduplicated enqueue records nothing");
        assert_eq!(jobs[0].job_id, first.job.id.to_string());
        assert_eq!(jobs[0].job_type, "notify");
        assert_eq!(jobs[0].payload["kind"], "welcome");
    }

    #[tokio::test]
    async fn an_enqueue_outside_capture_records_nothing() {
        let store = MemoryJobStore::new();
        let handle = RecordingHandle::default();
        store.enqueue(keyed_job("k")).await.expect("enqueues");
        assert!(handle.take().jobs.is_empty());
    }
}
