//! The DataSubjectOperation trace test.
//!
//! A seeded driver picks the next step of one erasure: a claim by one of two workers, an attempt of
//! the real `DataSubjectHandler`, a failure, a cancellation, an answer of the identity provider, an
//! expired lease, the deadline and the purge. After each step it reads the database. With
//! `BAUKIT_TRACE_DIR` set, every seed writes `DataSubjectOperation/data_subject_operation-<seed>.ndjson`,
//! which `models/trace-check.sh` checks against `DataSubjectOperationTrace.tla`.
use super::*;

use baukit_core::clock::Clock as _;
use baukit_jobs::{ClaimedJob, JobCancellation, JobHandler as _, JobLease};
use baukit_trace::{SelectedTraceSink, TraceRun, TraceSink as _, trace_event};
use fixture::Product;

const MODEL: &str = "DataSubjectOperation";
const SEEDS: u64 = 10;
const STEPS: usize = 40;
const WORKERS: [&str; 2] = ["w1", "w2"];
const LEASE: Duration = Duration::from_secs(3600);
const SUBJECT: &str = "erase@example.invalid";
const JOB_TYPES: [&str; 2] = [ERASURE_JOB_TYPE, FINALIZATION_JOB_TYPE];

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn random_schedules_end_the_operation_as_the_model_does() -> TestResult {
    let (mut completed, mut failed) = (0, 0);
    for seed in 1..=SEEDS {
        let mut driver = Driver::start(seed).await?;
        driver.random_walk().await?;
        match driver.ended_as {
            Some("completed") => completed += 1,
            Some("failed") => failed += 1,
            _ => {}
        }
        driver.sink.finish().await?;
    }
    assert!(
        completed > 0 && failed > 0,
        "{completed} completed, {failed} failed"
    );
    Ok(())
}

/// What the database holds, in the words of the model.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Stored {
    op: &'static str,
    job: &'static str,
    records: &'static str,
    identity: &'static str,
}

struct Driver {
    f: Fixture,
    id: Uuid,
    login: bool,
    subjects: i64,
    held: [Option<ClaimedJob>; 2],
    late: bool,
    ended_as: Option<&'static str>,
    random: u64,
    sink: SelectedTraceSink,
}

impl Driver {
    async fn start(seed: u64) -> Result<Self, Box<dyn Error>> {
        let login = !seed.is_multiple_of(4);
        let f = Fixture::new(login).await?;
        let subjects = f.subject_count().await?;
        let token = f.token("privacy", "data-subject.erase")?;
        let (_, accepted) = f
            .post(&token, "operation-trace-01", request_body(&[SUBJECT]))
            .await?;
        let mut driver = Self {
            f,
            id: accepted.operation_id,
            login,
            subjects,
            held: [None, None],
            late: false,
            ended_as: None,
            random: seed,
            sink: SelectedTraceSink::from_env(TraceRun::new("data_subject_operation", seed)?),
        };
        let stored = driver.observe().await?;
        trace_event!(driver.sink, model: MODEL, node: "client", event: "Accept",
            args: { login: login },
            state: { op: stored.op, job: stored.job, records: stored.records, identity: stored.identity });
        Ok(driver)
    }

    fn below(&mut self, limit: usize) -> usize {
        self.random = self
            .random
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(self.random >> 33).expect("31 bits fit") % limit
    }

    async fn random_walk(&mut self) -> TestResult {
        for _ in 0..STEPS {
            let worker = self.below(WORKERS.len());
            match self.below(20) {
                0 => self.cancel().await?,
                1 | 2 => self.fail(worker).await?,
                3 => self.expire_lease().await?,
                4 => self.pass_deadline().await?,
                5 => self.purge().await?,
                6..=8 => self.answer_provider().await?,
                _ if self.held[worker].is_some() => self.attempt(worker).await?,
                _ => self.claim(worker).await?,
            }
            if self.ended_as == Some("purged") {
                break;
            }
        }
        Ok(())
    }

    /// Reads the database and checks what a person may rely on.
    async fn observe(&mut self) -> Result<Stored, Box<dyn Error>> {
        let op: Option<String> =
            sqlx::query_scalar("SELECT status FROM data_subject_operations WHERE id = $1")
                .bind(self.id)
                .fetch_optional(&self.f.pool)
                .await?;
        let job: Option<String> =
            sqlx::query_scalar("SELECT status FROM job_outbox WHERE idempotency_key = $1")
                .bind(self.id.to_string())
                .fetch_optional(&self.f.pool)
                .await?;
        let identity: Option<String> = sqlx::query_scalar("SELECT state FROM erasure_operations")
            .fetch_optional(&self.f.pool)
            .await?;
        let stored = Stored {
            op: named(op.as_deref(), "purged")?,
            job: named(job.as_deref(), "none")?,
            records: if self.f.subject_count().await? < self.subjects {
                "erased"
            } else {
                "present"
            },
            identity: self.identity(identity.as_deref())?,
        };
        let stored = Stored {
            job: if stored.job == "pending" {
                "queued"
            } else {
                stored.job
            },
            ..stored
        };
        if stored.op == "completed" {
            assert_eq!(stored.records, "erased");
            assert!(matches!(stored.identity, "none" | "completed"));
        }
        if stored.op == "pending" {
            assert!(matches!(stored.job, "queued" | "running"), "{stored:?}");
        }
        match self.ended_as {
            Some(ended) => assert!(stored.op == ended || stored.op == "purged"),
            None => assert_ne!(stored.op, "purged"),
        }
        self.ended_as = (stored.op != "pending").then_some(stored.op);
        Ok(stored)
    }

    /// Without a login nothing is deleted at the provider, and the erasure completes at once.
    fn identity(&self, state: Option<&str>) -> Result<&'static str, String> {
        match state {
            Some("completed") if !self.login => Ok("none"),
            state => named(state, "none"),
        }
    }

    async fn log(&mut self, node: &'static str, event: &'static str) -> TestResult {
        let stored = self.observe().await?;
        trace_event!(self.sink, model: MODEL, node: node, event: event,
            args: {},
            state: { op: stored.op, job: stored.job, records: stored.records, identity: stored.identity });
        Ok(())
    }

    async fn log_worker(&mut self, worker: usize, event: &'static str) -> TestResult {
        let stored = self.observe().await?;
        trace_event!(self.sink, model: MODEL, node: WORKERS[worker], event: event,
            args: { worker: WORKERS[worker] },
            state: { op: stored.op, job: stored.job, records: stored.records, identity: stored.identity });
        Ok(())
    }

    async fn claim(&mut self, worker: usize) -> TestResult {
        sqlx::query("UPDATE job_outbox SET run_after = created_at WHERE idempotency_key = $1 AND status = 'pending'")
            .bind(self.id.to_string())
            .execute(&self.f.pool)
            .await?;
        let before = self.observe().await?;
        let claimed = PostgresJobStore::new(self.f.pool.clone())
            .claim(WORKERS[worker], &JOB_TYPES, self.f.clock.now(), LEASE)
            .await?;
        if claimed.is_some() {
            self.held[worker] = claimed;
            return self.log_worker(worker, "Claim").await;
        }
        if before.job == "running" && self.observe().await?.job == "failed" {
            return self.log(WORKERS[worker], "EndExpiredJob").await;
        }
        assert_ne!(before.job, "queued", "a waiting job was not claimed");
        Ok(())
    }

    async fn attempt(&mut self, worker: usize) -> TestResult {
        let Some(job) = self.held[worker].take() else {
            return Ok(());
        };
        let holds = self.holds(&job, worker).await?;
        let handler =
            DataSubjectHandler::new(self.f.store.clone(), Arc::<Product>::clone(&self.f.product));
        let cancellation = JobCancellation::detached(JobLease::of(&job, WORKERS[worker]));
        let answer = handler.handle(&job, cancellation).await;
        assert_eq!(answer.is_ok(), holds, "{answer:?}");
        self.log_worker(worker, if holds { "Commit" } else { "Fail" })
            .await
    }

    async fn holds(&self, job: &ClaimedJob, worker: usize) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM job_outbox WHERE id = $1 AND status = 'running' AND locked_by = $2 AND attempts = $3 AND locked_until > now())")
            .bind(job.id)
            .bind(WORKERS[worker])
            .bind(i32::try_from(job.attempts).expect("two attempts fit"))
            .fetch_one(&self.f.pool)
            .await
    }

    async fn fail(&mut self, worker: usize) -> TestResult {
        let Some(job) = self.held[worker].take() else {
            return Ok(());
        };
        let now = self.f.clock.now();
        PostgresJobStore::new(self.f.pool.clone())
            .record_failure(
                &JobLease::of(&job, WORKERS[worker]),
                true,
                now,
                "job_timed_out",
                now,
            )
            .await?;
        self.log_worker(worker, "Fail").await
    }

    async fn cancel(&mut self) -> TestResult {
        if self.observe().await?.job != "queued" {
            return Ok(());
        }
        let mut transaction = self.f.pool.begin().await?;
        let jobs = PostgresJobStore::new(self.f.pool.clone());
        let mut cancelled = 0;
        for kind in JOB_TYPES {
            cancelled += jobs
                .request_cancellation_by_key_in_transaction(
                    &mut transaction,
                    kind,
                    &self.id.to_string(),
                    self.f.clock.now(),
                )
                .await?
                .cancelled_pending;
        }
        transaction.commit().await?;
        assert_eq!(cancelled, 1);
        self.log("operator", "Cancel").await
    }

    async fn expire_lease(&mut self) -> TestResult {
        let expired = sqlx::query("UPDATE job_outbox SET locked_until = now() - interval '1 minute' WHERE idempotency_key = $1 AND status = 'running' AND locked_until > now()")
            .bind(self.id.to_string())
            .execute(&self.f.pool)
            .await?
            .rows_affected();
        if expired == 0 {
            return Ok(());
        }
        self.log("database", "LeaseExpires").await
    }

    async fn pass_deadline(&mut self) -> TestResult {
        if self.late || self.ended_as.is_some() {
            return Ok(());
        }
        let moved = sqlx::query("UPDATE data_subject_operations SET identity_deletion_started_at = now() - interval '2 days' WHERE id = $1 AND identity_deletion_started_at IS NOT NULL")
            .bind(self.id)
            .execute(&self.f.pool)
            .await?
            .rows_affected();
        if moved == 0 {
            return Ok(());
        }
        self.late = true;
        self.log("database", "DeadlinePasses").await
    }

    async fn purge(&mut self) -> TestResult {
        let long_after = self.f.clock.now() + SignedDuration::from_hours(24 * 500);
        let purged = self.f.store.purge_expired(long_after, 10).await?;
        assert_eq!(purged == 1, self.ended_as.is_some());
        if purged == 0 {
            return Ok(());
        }
        self.log("maintenance", "Purge").await
    }

    async fn answer_provider(&mut self) -> TestResult {
        if self.observe().await?.identity != "pending" {
            return Ok(());
        }
        let result = if self.below(3) == 0 {
            self.f
                .deleter
                .push_outcome(Err(baukit_erasure::IdentityDeletionError::Permanent));
            "failed"
        } else {
            "completed"
        };
        let handler = baukit_erasure::IdentityDeletionHandler::new(
            self.f.erasure.store().clone(),
            "fixture".into(),
            Arc::<baukit_test::FakeIdentityAccountDeleter>::clone(&self.f.deleter),
        );
        self.f
            .run_handler_until(Arc::new(handler), || async {
                sqlx::query_scalar(
                    "SELECT NOT EXISTS (SELECT 1 FROM erasure_operations WHERE state = 'pending')",
                )
                .fetch_one(&self.f.pool)
                .await
            })
            .await?;
        let stored = self.observe().await?;
        assert_eq!(stored.identity, result);
        trace_event!(self.sink, model: MODEL, node: "provider", event: "Provider",
            args: { result: result },
            state: { op: stored.op, job: stored.job, records: stored.records, identity: stored.identity });
        Ok(())
    }
}

fn named(status: Option<&str>, absent: &'static str) -> Result<&'static str, String> {
    Ok(match status {
        None => absent,
        Some("pending") => "pending",
        Some("running") => "running",
        Some("completed") => "completed",
        Some("failed") => "failed",
        Some("cancelled") => "cancelled",
        Some(other) => return Err(format!("the model has no status {other}")),
    })
}
