use jiff::Timestamp;
use serde_json::json;
use thiserror::Error;

use crate::{
    EnqueueOutcome, FixedUtcInterval, FixedUtcIntervalError, FixedUtcSlot, Job, JobStatus,
    JobStore, NewJob, StoreError, store::validate_slot_key_prefix,
};

const SLOT_FIELD: &str = "slot";

/// A job type that runs once per [`FixedUtcInterval`] slot.
///
/// Each slot is one row with payload `{"slot": <slot start>}`, `run_after` at
/// the slot start and the slot's [`FixedUtcSlot::identifier`] as idempotency
/// key, so every replica can enqueue the same slot safely.
/// [`Self::with_key_prefix`] puts a prefix in front of that key. The handler
/// enqueues [`Self::next_job`] when a slot succeeds. Register the job with
/// [`WorkerRunner::with_recurring`](crate::WorkerRunner::with_recurring) so
/// the runner enqueues the next slot when no later one is waiting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecurringJob {
    job_type: &'static str,
    interval: FixedUtcInterval,
    max_attempts: u32,
    key_prefix: &'static str,
}

impl RecurringJob {
    /// Describes a recurring job type and the attempt budget of each slot.
    #[must_use]
    pub const fn new(
        job_type: &'static str,
        interval: FixedUtcInterval,
        max_attempts: u32,
    ) -> Self {
        Self {
            job_type,
            interval,
            max_attempts,
            key_prefix: "",
        }
    }

    /// Puts `prefix` in front of the slot identifier in every idempotency key.
    ///
    /// Use it when a type already has rows under such keys, for example
    /// `"feed.refresh:"` for `feed.refresh:fixed-utc:1788526800`. Without it, the
    /// first slots after the change get a second row and run twice.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidInput`] when the prefix is blank or longer than 477 characters.
    pub fn with_key_prefix(self, prefix: &'static str) -> Result<Self, StoreError> {
        validate_slot_key_prefix(prefix)?;
        Ok(Self {
            key_prefix: prefix,
            ..self
        })
    }

    /// Returns the static job type.
    #[must_use]
    pub const fn job_type(&self) -> &'static str {
        self.job_type
    }

    /// Returns the row for `slot`.
    #[must_use]
    pub fn job_for(&self, slot: FixedUtcSlot) -> NewJob {
        NewJob::new(
            self.job_type,
            json!({ SLOT_FIELD: slot.starts_at() }),
            self.max_attempts,
        )
        .run_after(slot.starts_at())
        .idempotency_key(format!("{}{}", self.key_prefix, slot.identifier()))
    }

    /// Reads the slot a claimed row of this type runs.
    ///
    /// # Errors
    ///
    /// [`RecurringJobError::InvalidPayload`] when the row is of another type, has
    /// no slot, or its slot is not aligned to the interval, and
    /// [`RecurringJobError::Interval`] when the slot is out of range.
    pub fn slot_of(&self, job: &Job) -> Result<FixedUtcSlot, RecurringJobError> {
        if job.job_type != self.job_type {
            return Err(RecurringJobError::InvalidPayload);
        }
        let starts_at: Timestamp = job
            .payload
            .get(SLOT_FIELD)
            .cloned()
            .and_then(|slot| serde_json::from_value(slot).ok())
            .ok_or(RecurringJobError::InvalidPayload)?;
        let slot = self.interval.slot_at(starts_at)?;
        if slot.starts_at() != starts_at {
            return Err(RecurringJobError::InvalidPayload);
        }
        Ok(slot)
    }

    /// Returns the row for the first slot after both `job`'s slot and `now`.
    ///
    /// # Errors
    ///
    /// The errors of [`Self::slot_of`], and [`RecurringJobError::Interval`]
    /// when the next slot is out of range.
    pub fn next_job(&self, job: &Job, now: Timestamp) -> Result<NewJob, RecurringJobError> {
        let slot = self.slot_of(job)?;
        Ok(self.job_for(self.interval.next_slot(slot, now)?))
    }

    /// Enqueues the slot containing `now`, or the next slot when the current
    /// one already failed or was cancelled. Safe to call from every replica at startup.
    ///
    /// # Errors
    ///
    /// [`StoreError::InvalidInput`] when the slot is out of range, and the
    /// errors of [`JobStore::enqueue`].
    pub async fn enqueue_initial(
        &self,
        store: &impl JobStore,
        now: Timestamp,
    ) -> Result<EnqueueOutcome, StoreError> {
        let current = self.interval.slot_at(now).map_err(invalid_slot)?;
        let outcome = store.enqueue(self.job_for(current)).await?;
        if !matches!(outcome.job.status, JobStatus::Failed | JobStatus::Cancelled) {
            return Ok(outcome);
        }
        let next = self
            .interval
            .next_slot(current, now)
            .map_err(invalid_slot)?;
        store.enqueue(self.job_for(next)).await
    }

    /// Enqueues the first slot after `now` when no row of this type is pending or running.
    ///
    /// The slot containing `now` stays out: its row may have finished and been purged, and the
    /// idempotency key of a purged row no longer stops a second run.
    pub(crate) async fn resume(
        &self,
        store: &impl JobStore,
        now: Timestamp,
    ) -> Result<Option<EnqueueOutcome>, StoreError> {
        let depth = store.queue_depth(&[self.job_type]).await?;
        if depth.pending > 0 || depth.running > 0 {
            return Ok(None);
        }
        let next = self
            .interval
            .slot_at(now)
            .and_then(|current| self.interval.next_slot(current, now))
            .map_err(invalid_slot)?;
        store.enqueue(self.job_for(next)).await.map(Some)
    }
}

fn invalid_slot(error: FixedUtcIntervalError) -> StoreError {
    StoreError::InvalidInput(format!("recurring job slot: {error}"))
}

/// A row that does not describe a slot of its [`RecurringJob`].
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum RecurringJobError {
    /// The row is of another type or its payload has no aligned slot.
    #[error("recurring job payload has no aligned slot")]
    InvalidPayload,
    /// The slot or the next slot is out of range.
    #[error(transparent)]
    Interval(#[from] FixedUtcIntervalError),
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::{MemoryJobStore, recurring::LONGEST_SLOT_IDENTIFIER};

    const PREFIX: &str = "feed.refresh:";

    fn hourly() -> RecurringJob {
        let interval = FixedUtcInterval::new(Duration::from_secs(3600)).expect("interval");
        RecurringJob::new("feed.refresh", interval, 3)
    }

    fn noon() -> Timestamp {
        "2026-03-01T12:00:00Z".parse().expect("time")
    }

    fn key(recurring: RecurringJob) -> Option<String> {
        let slot = recurring.interval.slot_at(noon()).expect("slot");
        recurring.job_for(slot).idempotency_key
    }

    #[test]
    fn the_prefix_stands_in_front_of_the_slot_identifier() {
        let prefixed = hourly().with_key_prefix(PREFIX).expect("valid prefix");

        assert_eq!(key(hourly()).as_deref(), Some("fixed-utc:1772366400"));
        assert_eq!(
            key(prefixed).as_deref(),
            Some("feed.refresh:fixed-utc:1772366400")
        );
    }

    #[test]
    fn a_prefix_leaves_room_for_every_slot_identifier() {
        let earliest = format!("fixed-utc:{}", Timestamp::MIN.as_second());
        assert_eq!(earliest.len(), LONGEST_SLOT_IDENTIFIER);

        let longest: &'static str = "x".repeat(477).leak();
        let too_long: &'static str = "x".repeat(478).leak();
        assert!(hourly().with_key_prefix(longest).is_ok());
        for refused in ["", " ", too_long] {
            let result = hourly().with_key_prefix(refused);
            assert!(matches!(result, Err(StoreError::InvalidInput(_))));
        }
    }

    #[tokio::test]
    async fn a_slot_queued_by_hand_is_not_queued_again() {
        let store = MemoryJobStore::new();
        let by_hand = NewJob::new("feed.refresh", json!({ "slot": noon() }), 3)
            .run_after(noon())
            .idempotency_key(format!("{PREFIX}fixed-utc:{}", noon().as_second()));
        let queued = store.enqueue(by_hand).await.expect("enqueue");

        let recurring = hourly().with_key_prefix(PREFIX).expect("valid prefix");
        let outcome = recurring.enqueue_initial(&store, noon()).await;

        assert_eq!(outcome.expect("enqueue").job.id, queued.job.id);
        assert_eq!(store.jobs().len(), 1);
    }
}
