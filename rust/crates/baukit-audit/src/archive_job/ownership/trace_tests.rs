//! Docker-gated random runs of a database and its copy on one store, written as traces for `models/ArchiveOwner`.

use std::{
    collections::BTreeSet,
    ops::Range,
    pin::pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use baukit_test::DifferentialRng;
use baukit_trace::{SelectedTraceSink, TraceRecord, TraceRun, TraceSink as _};
use sqlx::{
    Connection as _, PgConnection, PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use tokio::sync::Notify;

use super::*;
use crate::{
    ArchivePart, MemoryArchiveStore, RetentionPolicy,
    archive_job::{
        fixture::{Fixture, OLD_DAYS, TestResult, is_claim, login, one},
        service::AuditArchive,
    },
};

type Failure = Box<dyn std::error::Error>;

const MODEL: &str = "ArchiveOwner";
const SEEDS: u64 = 24;
const STEPS: usize = 18;
/// Most seeds start shortly before the first block of claims closes.
const CLAIMS_BEFORE: i64 = CLAIMS_PER_BLOCK - 2;
/// The claims of a time without a fault. They delete a whole block that can go.
const QUIET_CLAIMS: i64 = CLAIMS_PER_BLOCK / 10 + 3;
const ORIGINAL: &str = "original";
const COPY: &str = "copy";
/// Runs stop before one of their first calls of the store, or after it.
const CALLS: u64 = 16;
/// The seeds together have to meet each of these, or a green trace says nothing about it.
const EVENTS: [&str; 11] = [
    "copy during a run",
    "crash",
    "late put",
    "lost answer",
    "no wait",
    "original refused",
    "copy refused",
    "copy waits",
    "copy runs",
    "closed block refused",
    "late put to a deleted claim",
];

/// Lets a run wait before or after one call.
#[derive(Clone, Debug, Default)]
struct PausingStore {
    inner: MemoryArchiveStore,
    plan: Arc<Mutex<Plan>>,
    reached: Arc<Notify>,
    goes_on: Arc<Notify>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Plan {
    calls: u64,
    pause: Option<(u64, Pause)>,
    claim: Option<ClaimFault>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pause {
    Before,
    After,
}

/// What happens to the next put of a claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClaimFault {
    LosesAnswer,
    ArrivesLate,
}

#[derive(Debug, thiserror::Error)]
#[error("the answer got lost")]
struct LostAnswer;

impl PausingStore {
    fn planned(&self) -> MutexGuard<'_, Plan> {
        self.plan.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn plan(&self, pause: Option<(u64, Pause)>, claim: Option<ClaimFault>) {
        *self.planned() = Plan {
            calls: 0,
            pause,
            claim,
        };
    }

    fn left(&self) -> Plan {
        *self.planned()
    }

    fn fault(&self, key: &ArchiveKey) -> Option<ClaimFault> {
        let mut plan = self.planned();
        key.as_str()
            .starts_with("owner/run-")
            .then(|| plan.claim.take())
            .flatten()
    }

    async fn call<T>(&self, call: impl Future<Output = T>) -> T {
        let pause = {
            let mut plan = self.planned();
            plan.calls += 1;
            let calls = plan.calls;
            plan.pause.take_if(|(at, _)| *at == calls)
        };
        let pause = pause.map(|(_, pause)| pause);
        if pause == Some(Pause::Before) {
            self.reached.notify_one();
            self.goes_on.notified().await;
        }
        let answer = call.await;
        if pause == Some(Pause::After) {
            self.reached.notify_one();
            self.goes_on.notified().await;
        }
        answer
    }
}

impl ArchiveStore for PausingStore {
    async fn put(&self, key: &ArchiveKey, body: Bytes) -> Result<(), ArchiveError> {
        self.call(async {
            let fault = self.fault(key);
            if fault == Some(ClaimFault::ArrivesLate) {
                self.inner.delay_next_put();
            }
            let put = self.inner.put(key, body).await;
            match fault {
                Some(ClaimFault::LosesAnswer) => {
                    Err(ArchiveError::Unavailable(Box::new(LostAnswer)))
                }
                _ => put,
            }
        })
        .await
    }

    async fn read_range(
        &self,
        key: &ArchiveKey,
        range: Range<u64>,
    ) -> Result<ArchivePart, ArchiveError> {
        self.call(self.inner.read_range(key, range)).await
    }

    async fn delete(&self, key: &ArchiveKey) -> Result<(), ArchiveError> {
        self.call(self.inner.delete(key)).await
    }
}

/// What a run of the job does with the store.
#[derive(Clone, Copy, Debug)]
enum Work {
    Claim,
    Archive,
    Clean,
}

/// What somebody does at the pause of a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Meanwhile {
    Kill,
    Copy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Original {
    New,
    Archived,
    Stopped,
}

struct World {
    seed: u64,
    fixture: Fixture,
    store: PausingStore,
    recorder: trace::Recorder,
    rng: DifferentialRng,
    copy: Option<PgPool>,
    copy_waits: bool,
    original: Original,
    late: bool,
    met: BTreeSet<&'static str>,
}

impl World {
    async fn new(seed: u64) -> Result<Self, Failure> {
        let fixture = Fixture::new().await?;
        fixture.append("tenant-a", &login(1), OLD_DAYS).await?;
        OwnerTable::new(fixture.pool.clone()).load("first").await?;
        Ok(Self {
            seed,
            fixture,
            store: PausingStore::default(),
            recorder: trace::Recorder::new(MODEL, "test"),
            rng: DifferentialRng::new(seed),
            copy: None,
            copy_waits: false,
            original: Original::New,
            late: false,
            met: BTreeSet::new(),
        })
    }

    /// The numbers of the claims in the store.
    fn numbers(&self) -> BTreeSet<u32> {
        let keys = self.store.inner.keys();
        keys.iter()
            .filter_map(|key| key.as_str().strip_prefix("owner/run-")?.parse().ok())
            .collect()
    }

    fn claims(&self) -> String {
        let words: Vec<String> = self.numbers().iter().map(ToString::to_string).collect();
        words.join(" ")
    }

    /// Claims of the original without a fault.
    async fn quiet(&mut self, claims: i64) -> TestResult {
        self.store.plan(None, None);
        let recorder = self.recorder.at(ORIGINAL);
        for _ in 0..claims {
            let run = Self::work(self.fixture.pool.clone(), self.store.clone(), Work::Claim);
            let result = recorder.during(run).await;
            self.judge(ORIGINAL, self.copy.is_some(), false, &result);
        }
        Ok(())
    }

    fn line(&self, line: TraceRecord) {
        self.recorder.add(line.state("claims", self.claims()));
    }

    /// Copies the database with everything that is committed.
    async fn copy(&mut self, waits: bool) -> TestResult {
        let options: PgConnectOptions = self.fixture.url().parse()?;
        let from = options.get_database().ok_or("no database")?.to_owned();
        let name = format!("{from}_copy");
        let mut admin = PgConnection::connect_with(&options.clone().database("postgres")).await?;
        sqlx::query(
            "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity \
             WHERE datname = $1 AND pid <> pg_backend_pid()",
        )
        .bind(&from)
        .execute(&mut admin)
        .await?;
        let copy = format!("CREATE DATABASE \"{name}\" TEMPLATE \"{from}\"");
        sqlx::raw_sql(sqlx::AssertSqlSafe(copy))
            .execute(&mut admin)
            .await?;
        self.copy = Some(
            PgPoolOptions::new()
                .connect_with(options.database(&name))
                .await?,
        );
        self.copy_waits = waits;
        if !waits {
            self.met.insert("no wait");
        }
        self.line(TraceRecord::new(MODEL, "test", "Copy").arg("waits", waits));
        Ok(())
    }

    fn land(&mut self) {
        if std::mem::take(&mut self.late) {
            let oldest = self.numbers().first().copied();
            self.store.inner.land_delayed_puts();
            if self.numbers().first().copied() < oldest {
                self.met.insert("late put to a deleted claim");
            }
            self.line(TraceRecord::new(MODEL, "test", "Land"));
            self.met.insert("late put");
        }
    }

    async fn end_wait(&self, pool: &PgPool) -> TestResult {
        let owners = OwnerTable::new(pool.clone());
        owners.load("first").await?;
        sqlx::query("UPDATE baukit_audit_archive_owners SET waits_until = NULL")
            .execute(pool)
            .await?;
        Ok(())
    }

    async fn work(pool: PgPool, store: PausingStore, work: Work) -> Result<(), AuditArchiveError> {
        let stores = one(&store);
        if matches!(work, Work::Claim) {
            return Ownership::new(OwnerTable::new(pool), &stores).start().await;
        }
        let archive = AuditArchive::open(pool, stores, &RetentionPolicy::default()).await?;
        if matches!(work, Work::Archive) {
            return archive.archive_chains().await.map(drop);
        }
        archive.remove_expired().await.map(drop)
    }

    /// No put of a run can arrive after the grace period.
    async fn pass_grace(pool: &PgPool) -> TestResult {
        sqlx::raw_sql(
            "ALTER TABLE baukit_audit_archive_segments DISABLE TRIGGER USER; \
             UPDATE baukit_audit_archive_segments SET deadline = now() - interval '25 hours'; \
             ALTER TABLE baukit_audit_archive_segments ENABLE TRIGGER USER;",
        )
        .execute(pool)
        .await?;
        Ok(())
    }

    fn draw_fault(&mut self) -> Option<ClaimFault> {
        match self.rng.below(8) {
            0 => Some(ClaimFault::LosesAnswer),
            1 if !self.late => Some(ClaimFault::ArrivesLate),
            _ => None,
        }
    }

    /// One run of the job in one of the databases, with at most one fault.
    async fn run(
        &mut self,
        side: &'static str,
        work: Work,
        fault: Option<ClaimFault>,
    ) -> TestResult {
        if self.rng.chance(1, 2) {
            self.land();
        }
        let pool = match (&self.copy, side) {
            (Some(copy), COPY) => copy.clone(),
            _ => self.fixture.pool.clone(),
        };
        if matches!(work, Work::Clean) {
            Self::pass_grace(&pool).await?;
        }
        let quarters = if matches!(work, Work::Archive) { 3 } else { 1 };
        let copies = side == ORIGINAL && self.copy.is_none() && self.rng.chance(1, 4);
        let meanwhile = match fault {
            None if copies => Some(Meanwhile::Copy),
            None if self.rng.chance(quarters, 4) => Some(Meanwhile::Kill),
            _ => None,
        };
        let pause = meanwhile.map(|_| {
            let when = if copies || self.rng.chance(1, 2) {
                Pause::Before
            } else {
                Pause::After
            };
            (1 + self.rng.below(CALLS), when)
        });
        self.store.plan(pause, fault);

        let recorder = self.recorder.at(side);
        let copied_before = self.copy.is_some();
        let result = {
            let run = Self::work(pool, self.store.clone(), work);
            let mut run = pin!(recorder.during(run));
            let reached = Arc::clone(&self.store.reached);
            let ended = tokio::select! {
                result = &mut run => Some(result),
                () = reached.notified() => None,
            };
            match (ended, meanwhile) {
                (Some(result), _) => Some(result),
                (None, Some(Meanwhile::Copy)) => {
                    self.copy(true).await?;
                    self.met.insert("copy during a run");
                    self.store.goes_on.notify_one();
                    Some(run.await)
                }
                (None, _) => None,
            }
        };
        let Some(result) = result else {
            self.line(TraceRecord::new(MODEL, side, "Crash"));
            self.met.insert("crash");
            return Ok(());
        };
        let fault = fault.filter(|_| self.store.left().claim.is_none());
        if let Some(fault) = fault {
            self.late |= fault == ClaimFault::ArrivesLate;
            self.met.insert("lost answer");
        }
        self.judge(
            side,
            copied_before,
            fault == Some(ClaimFault::ArrivesLate),
            &result,
        );
        Ok(())
    }

    fn judge(
        &mut self,
        side: &'static str,
        copied_before: bool,
        may_fail: bool,
        result: &Result<(), AuditArchiveError>,
    ) {
        match result {
            Ok(()) if side == ORIGINAL => self.copy_waits &= !copied_before,
            Ok(()) => drop(self.met.insert("copy runs")),
            Err(AuditArchiveError::NotTheOwner { reason, .. }) => {
                assert!(self.copy.is_some(), "a database without a copy stopped");
                self.met.insert(if side == ORIGINAL {
                    "original refused"
                } else {
                    "copy refused"
                });
                if *reason == "another copy of this database went on for many claims" {
                    self.met.insert("closed block refused");
                }
            }
            Err(error) => assert!(may_fail, "{side}: {error}"),
        }
    }

    async fn run_copy(&mut self) -> TestResult {
        let Some(pool) = self.copy.clone() else {
            return Ok(());
        };
        if self.copy_waits {
            let waiting = Self::work(pool, self.store.clone(), Work::Claim);
            let waiting = self.recorder.at(COPY).during(waiting).await;
            assert!(
                matches!(waiting, Err(AuditArchiveError::Waiting { .. })),
                "{waiting:?}"
            );
            self.met.insert("copy waits");
            return Ok(());
        }
        self.end_wait(&pool).await?;
        let work = if self.rng.chance(1, 2) {
            Work::Claim
        } else {
            Work::Clean
        };
        let fault = self.draw_fault();
        self.run(COPY, work, fault).await
    }

    async fn run_original(&mut self) -> TestResult {
        let work = match self.rng.below(3) {
            0 | 1 if self.original == Original::New => Work::Archive,
            0 | 1 if self.original == Original::Archived => Work::Clean,
            _ => Work::Claim,
        };
        if matches!(work, Work::Archive) {
            self.original = Original::Archived;
        }
        let fault = self.draw_fault();
        self.run(ORIGINAL, work, fault).await
    }

    async fn step(&mut self) -> TestResult {
        let drawn = self.rng.below(10);
        if self.copy.is_none() && (self.seed.is_multiple_of(4) || drawn == 0) {
            let waits = self.rng.chance(1, 2);
            return self.copy(waits).await;
        }
        if self.copy.is_some() && self.original != Original::Stopped && drawn == 1 {
            self.original = Original::Stopped;
            self.copy_waits = false;
            self.line(TraceRecord::new(MODEL, "test", "StopForGood"));
            return Ok(());
        }
        if self.original != Original::Stopped && (drawn > 8 || (self.late && drawn > 6)) {
            return self.quiet(QUIET_CLAIMS).await;
        }
        if self.original == Original::Stopped || (self.copy.is_some() && drawn < 6) {
            return self.run_copy().await;
        }
        self.run_original().await
    }

    async fn write(&self, seed: u64) -> TestResult {
        let sink = SelectedTraceSink::from_env(TraceRun::new("archive_owner", seed)?);
        for line in self.recorder.take() {
            sink.emit(line).await;
        }
        sink.finish().await?;
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn archive_owner_trace_matches_the_model() -> TestResult {
    let mut met = BTreeSet::new();
    for seed in 0..SEEDS {
        let mut world = World::new(seed).await?;
        if !seed.is_multiple_of(3) {
            world.quiet(CLAIMS_BEFORE).await?;
        }
        if seed % 3 == 1 {
            let late = Some(ClaimFault::ArrivesLate);
            world.run(ORIGINAL, Work::Claim, late).await?;
        }
        for _ in 0..STEPS {
            world.step().await?;
        }
        world.write(seed).await?;
        assert!(world.store.inner.keys().iter().any(is_claim));
        met.extend(world.met);
    }
    let missing: Vec<_> = EVENTS
        .iter()
        .filter(|event| !met.contains(**event))
        .collect();
    assert!(missing.is_empty(), "no seed has {missing:?}");
    Ok(())
}
