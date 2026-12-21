//! What the simulation expects the store to hold, written down from the outside: every committed
//! operation with its fence, and the product rows that must exist. It shares no code with the
//! store or the kernel.

use std::collections::{BTreeMap, BTreeSet};

use baukit_erasure::ErasureState;
use baukit_jobs::{Job, JobStatus};
use baukit_sim::{Violation, ensure};
use jiff::Timestamp;
use uuid::Uuid;

#[derive(Debug)]
pub struct Operation {
    pub id: Uuid,
    pub job: Uuid,
    pub key: usize,
    pub fenced_at: Timestamp,
    pub state: ErasureState,
}

#[derive(Debug)]
struct SeenJob {
    attempts: u32,
    deferrals: u32,
    status: JobStatus,
}

#[derive(Debug, Default)]
pub struct Ledger {
    pub operations: Vec<Operation>,
    pub rows: BTreeSet<i64>,
    jobs: BTreeMap<Uuid, SeenJob>,
}

impl Ledger {
    pub fn with_rows(rows: BTreeSet<i64>) -> Self {
        Self {
            rows,
            ..Self::default()
        }
    }

    pub fn latest(&self) -> Option<&Operation> {
        self.operations.last()
    }

    pub fn by_key(&self, key: usize) -> Option<&Operation> {
        self.operations
            .iter()
            .find(|operation| operation.key == key)
    }

    /// Whether a session that logged in at `authenticated_at` is locked out: an erasure is
    /// unfinished, or the session is no newer than the latest one.
    pub fn fences(&self, authenticated_at: Timestamp) -> bool {
        let unfinished = self
            .operations
            .iter()
            .any(|operation| operation.state != ErasureState::Completed);
        let older = self
            .latest()
            .is_some_and(|operation| authenticated_at <= operation.fenced_at);
        unfinished || older
    }

    /// Records the commit of an erasure, which takes every product row with it.
    pub fn commit(
        &mut self,
        operation: Operation,
        authenticated_at: Timestamp,
    ) -> Result<(), Violation> {
        ensure(!self.fences(authenticated_at), || {
            "an erasure committed for a fenced session".to_owned()
        })?;
        ensure(self.by_key(operation.key).is_none(), || {
            format!("key {} started a second erasure", operation.key)
        })?;
        self.rows.clear();
        self.operations.push(operation);
        Ok(())
    }

    pub fn check_rows(&self, stored: &BTreeSet<i64>) -> Result<(), Violation> {
        ensure(stored == &self.rows, || {
            format!(
                "the product holds rows {stored:?}, but the commits leave {:?}",
                self.rows
            )
        })
    }

    /// Operations only move from pending to one end. One completes only once the identity account
    /// and the identity job are gone. A pending one always has a job that will run.
    pub fn observe(
        &mut self,
        index: usize,
        state: ErasureState,
        account_exists: bool,
        job: Option<JobStatus>,
    ) -> Result<(), Violation> {
        let Some(operation) = self.operations.get_mut(index) else {
            return Err(Violation::new(format!("no operation {index}")));
        };
        let before = operation.state;
        ensure(before == state || before == ErasureState::Pending, || {
            format!("operation {index} left {before:?} for {state:?}")
        })?;
        if state == ErasureState::Completed {
            ensure(before == state || !account_exists, || {
                format!("operation {index} completed while the identity account exists")
            })?;
            ensure(job.is_none(), || {
                format!("operation {index} is completed but still has its identity job")
            })?;
        }
        let stranded = state == ErasureState::Pending
            && !matches!(job, Some(JobStatus::Pending | JobStatus::Running));
        ensure(!stranded, || {
            format!("operation {index} is pending while its job is {job:?}")
        })?;
        operation.state = state;
        Ok(())
    }

    /// An operator's requeue is the one way back: the latest operation is pending again, and its
    /// job starts over with no attempts.
    pub fn requeue(&mut self) {
        self.requeue_job_alone();
        if let Some(operation) = self.operations.last_mut() {
            operation.state = ErasureState::Pending;
        }
    }

    /// The job starts over while its operation stays failed.
    pub fn requeue_job_alone(&mut self) {
        if let Some(operation) = self.operations.last() {
            self.jobs.remove(&operation.job);
        }
    }

    /// Attempts drop only when the job was deferred, and a finished job stays finished.
    pub fn observe_job(&mut self, job: &Job) -> Result<(), Violation> {
        let seen = SeenJob {
            attempts: job.attempts,
            deferrals: job.deferrals,
            status: job.status,
        };
        let Some(before) = self.jobs.insert(job.id, seen) else {
            return Ok(());
        };
        ensure(
            job.attempts >= before.attempts || job.deferrals > before.deferrals,
            || {
                format!(
                    "job attempts dropped from {} to {}",
                    before.attempts, job.attempts
                )
            },
        )?;
        let finished = matches!(
            before.status,
            JobStatus::Succeeded | JobStatus::Failed | JobStatus::Cancelled
        );
        ensure(!finished || before.status == job.status, || {
            format!("the job left {:?} for {:?}", before.status, job.status)
        })
    }
}
