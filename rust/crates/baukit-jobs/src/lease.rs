use jiff::Timestamp;
use uuid::Uuid;

use crate::{ClaimedJob, JobStatus};

/// Ownership of one claimed attempt.
///
/// Every runner slot of a process shares one `worker_id`, so the claim number
/// is what tells a stale attempt apart from the sibling slot that claimed the
/// job after it. No two claims of a job share a number, also when a release
/// gave the attempt back or an operator requeued the job.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JobLease {
    /// The claimed job.
    pub job_id: Uuid,
    /// Worker identifier written into `locked_by` at claim.
    pub worker_id: String,
    /// Number of the claim, equal to the `claims` of the row it returned.
    pub claim: u64,
}

impl JobLease {
    /// Creates a lease for the claim with this number.
    pub fn new(job_id: Uuid, worker_id: impl Into<String>, claim: u64) -> Self {
        Self {
            job_id,
            worker_id: worker_id.into(),
            claim,
        }
    }

    /// Returns the lease a claim by `worker_id` produced for `job`.
    pub fn of(job: &ClaimedJob, worker_id: impl Into<String>) -> Self {
        Self::new(job.id, worker_id, job.claims)
    }
}

/// The lease columns of one `job_outbox` row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LeaseRow<'a, T = Timestamp> {
    /// Current lifecycle state.
    pub status: JobStatus,
    /// `locked_by` column.
    pub locked_by: Option<&'a str>,
    /// `claims` column.
    pub claims: u64,
    /// `locked_until` column.
    pub locked_until: Option<T>,
    /// Whether `cancel_requested_at` is set.
    pub cancel_requested: bool,
}

/// Executable mirror of the SQL predicate every lease-owned write uses.
///
/// `allow_cancellation` is true only for the cancel acknowledgement, which
/// must still match after a cancellation request.
#[must_use]
pub fn lease_predicate_holds<T: PartialOrd + Copy>(
    row: &LeaseRow<'_, T>,
    worker_id: &str,
    claim: u64,
    now: T,
    allow_cancellation: bool,
) -> bool {
    row.status == JobStatus::Running
        && row.locked_by == Some(worker_id)
        && row.claims == claim
        && row.locked_until.is_some_and(|until| until > now)
        && (allow_cancellation || !row.cancel_requested)
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// K-17: a stale attempt never satisfies the lease predicate.
    ///
    /// Bounds: two worker ids, claims below 4, `u8` instants (the
    /// predicate is generic over the instant type, so this covers ordering
    /// without jiff's internals). Worker ids are 8 bytes, so the string
    /// compare unwinds at most 9 times.
    /// Guards: baukit_jobs::lease::lease_predicate_holds
    /// Mutant: crates/baukit-jobs/src/lease.rs: `row.claims == claim` -> `row.claims >= claim`
    #[kani::proof]
    #[kani::unwind(9)]
    fn stale_attempt_never_holds_the_lease() {
        let workers = ["worker-a", "worker-b"];
        let row_worker: bool = kani::any();
        let caller_worker: bool = kani::any();
        let row_claims = u64::from(kani::any::<u8>() % 4);
        let stale_claim = u64::from(kani::any::<u8>() % 4);
        kani::assume(stale_claim != row_claims);
        let until: u8 = kani::any();
        let now: u8 = kani::any();
        let row = LeaseRow {
            status: JobStatus::Running,
            locked_by: Some(workers[usize::from(row_worker)]),
            claims: row_claims,
            locked_until: Some(until),
            cancel_requested: kani::any(),
        };
        assert!(!lease_predicate_holds(
            &row,
            workers[usize::from(caller_worker)],
            stale_claim,
            now,
            kani::any(),
        ));
        kani::cover!(row_worker == caller_worker && now < until);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running(claims: u64, until: Timestamp) -> LeaseRow<'static> {
        LeaseRow {
            status: JobStatus::Running,
            locked_by: Some("worker"),
            claims,
            locked_until: Some(until),
            cancel_requested: false,
        }
    }

    #[test]
    fn only_the_latest_attempt_of_the_owner_holds_an_unexpired_lease() {
        let now = Timestamp::UNIX_EPOCH;
        let later = Timestamp::from_second(1).expect("valid timestamp");
        let row = running(2, later);
        assert!(lease_predicate_holds(&row, "worker", 2, now, false));
        assert!(!lease_predicate_holds(&row, "worker", 1, now, false));
        assert!(!lease_predicate_holds(&row, "other", 2, now, false));
        assert!(!lease_predicate_holds(&row, "worker", 2, later, false));
        let cancelled = LeaseRow {
            cancel_requested: true,
            ..row
        };
        assert!(!lease_predicate_holds(&cancelled, "worker", 2, now, false));
        assert!(lease_predicate_holds(&cancelled, "worker", 2, now, true));
    }
}
