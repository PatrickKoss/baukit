//! Docker-gated random runs of the archive, written as traces for `models/AuditArchive`.

use std::collections::{BTreeMap, BTreeSet};

use baukit_core::clock::SystemClock;
use baukit_credential_vault::managed::PostgresKeyRingStore;
use baukit_test::DifferentialRng;
use baukit_trace::{SelectedTraceSink, TraceMap, TraceRecord, TraceRun, TraceSink as _};
use uuid::Uuid;

use super::*;
use crate::{
    ActivityLog as _, MemoryArchiveStore,
    archive_job::{
        ChainSegment, SegmentObject,
        activity_fixture::{ActivityFixture, OTHER, OWNER},
        activity_run::{ActivityRun, FeedsOutcome},
        chain_run::{ChainKey, ChainOutcome, ChainRun},
        fixture::{TestResult, exported, login, main_of, objects},
        postgres_activity::{Feeds, SealedFeeds},
    },
};

type Failure = Box<dyn std::error::Error>;

const MODEL: &str = "AuditArchive";
const SEEDS: u64 = 24;
const STEPS: usize = 60;
const ENTRIES: u32 = 6;
/// Below `MaxFaults` of the trace config, which counts a run that failed as a crash.
const FAULTS: u32 = 8;
/// The seeds together have to take each of these steps, or a green trace says nothing about it.
const CHAIN_REMOVALS: [&str; 6] = [
    "GiveUp",
    "MarkPayload",
    "DeletePayload",
    "EndSegment",
    "DeleteObjects",
    "DeleteRow",
];
const ACTIVITY_REMOVALS: [&str; 4] = ["GiveUp", "EndSegment", "DeleteObjects", "DeleteRow"];
const TENANT: &str = "tenant-a";
/// Entry `e` is so many days old, less `e`.
const FIRST_AGE: u32 = 120;

struct ChainWork<'a> {
    run: ChainRun<'a, MemoryArchiveStore, SystemClock>,
    batch: Option<(ChainSegment, Vec<SegmentObject>)>,
    written: bool,
}

struct ActivityWork<'a> {
    run: ActivityRun<'a, MemoryArchiveStore, PostgresKeyRingStore, SystemClock>,
    feeds: Option<Feeds>,
    sealed: Option<SealedFeeds>,
    written: bool,
}

enum Work<'a> {
    Chain(ChainWork<'a>),
    Activity(ActivityWork<'a>),
}

/// What a step of a run did, as the model names it.
enum Did {
    Step(&'static str, TraceMap),
    Ended(&'static str, TraceMap),
    Failed,
}

struct Worker<'a> {
    work: Work<'a>,
    segment: Uuid,
}

#[derive(Clone, Debug)]
struct Row {
    status: String,
    parts: BTreeSet<String>,
}

struct World<'a> {
    fixture: &'a ActivityFixture,
    key: &'a ChainKey,
    stream: &'static str,
    sink: SelectedTraceSink,
    rng: DifferentialRng,
    workers: BTreeMap<&'static str, Worker<'a>>,
    numbers: BTreeMap<Uuid, u32>,
    batches: BTreeMap<Uuid, BTreeSet<u32>>,
    written: BTreeSet<u32>,
    expired: BTreeSet<u32>,
    erased: BTreeSet<&'static str>,
    /// Entries up to this one have expired, for the odd and the even ones.
    ends: [u32; 2],
    faults: u32,
    removals: BTreeSet<&'static str>,
}

fn text(numbers: &BTreeSet<u32>) -> String {
    let words: Vec<String> = numbers.iter().map(ToString::to_string).collect();
    words.join(" ")
}

fn entry_of(target: Uuid) -> Result<u32, Failure> {
    Ok(u32::try_from(target.as_u128())?)
}

const fn user_of(entry: u32) -> &'static str {
    if entry % 2 == 1 { "u1" } else { "u2" }
}

impl ChainWork<'_> {
    async fn step(&mut self, rows: i64) -> Result<Did, Failure> {
        let Some((segment, objects)) = &self.batch else {
            let Some(segment) = self.run.read(rows).await? else {
                self.run.give_up().await?;
                return Ok(Did::Ended("ReadNothing", TraceMap::new()));
            };
            let read = segment
                .entries()
                .iter()
                .map(|entry| u32::try_from(entry.seq))
                .collect::<Result<_, _>>()?;
            let objects = segment.encode()?;
            self.batch = Some((segment, objects));
            return Ok(read_batch(&read));
        };
        if !self.written {
            self.written = self.run.write(objects).await.is_ok();
            return Ok(read_back(self.written));
        }
        match self.run.commit(segment, objects).await {
            Ok(ChainOutcome::Stored(_)) => Ok(committed(true)),
            Ok(_) => Ok(Did::Failed),
            Err(AuditArchiveError::Overdue) => Ok(committed(false)),
            Err(error) => Err(error.into()),
        }
    }
}

impl ActivityWork<'_> {
    async fn step(&mut self, rows: i64) -> Result<Did, Failure> {
        let Some(feeds) = &mut self.feeds else {
            let read = match self.run.tables.oldest_due(&[]).await? {
                Some(start) => self.run.tables.read(start, rows, &[]).await?.feeds,
                None => Feeds::new(),
            };
            if read.is_empty() {
                self.run.give_up().await?;
                return Ok(Did::Ended("ReadNothing", TraceMap::new()));
            }
            let targets = read
                .values()
                .flatten()
                .map(|entry| entry_of(entry.target_id.ok_or("no target")?))
                .collect::<Result<_, _>>()?;
            self.feeds = Some(read);
            return Ok(read_batch(&targets));
        };
        let Some(sealed) = &self.sealed else {
            self.sealed = self.run.seal(feeds, &mut Vec::new()).await?;
            return Ok(match self.sealed {
                Some(_) => Did::Step("StoreKeys", TraceMap::new()),
                None => Did::Failed,
            });
        };
        if !self.written {
            self.written = self.run.write(sealed).await.is_ok();
            return Ok(read_back(self.written));
        }
        match self.run.commit(sealed, feeds).await {
            Ok(FeedsOutcome::Stored(_)) => Ok(committed(true)),
            Ok(_) => Ok(Did::Failed),
            Err(AuditArchiveError::Overdue) => Ok(committed(false)),
            Err(error) => Err(error.into()),
        }
    }
}

impl Work<'_> {
    const fn writes_next(&self) -> bool {
        match self {
            Self::Chain(work) => work.batch.is_some() && !work.written,
            Self::Activity(work) => work.sealed.is_some() && !work.written,
        }
    }

    async fn step(&mut self, rows: i64) -> Result<Did, Failure> {
        match self {
            Self::Chain(work) => work.step(rows).await,
            Self::Activity(work) => work.step(rows).await,
        }
    }

    async fn give_up(&self) -> Result<(), AuditArchiveError> {
        match self {
            Self::Chain(work) => work.run.give_up().await,
            Self::Activity(work) => work.run.give_up().await,
        }
    }
}

fn holds_no_object(status: &str) -> bool {
    matches!(status, "emptied" | "gone")
}

fn read_batch(rows: &BTreeSet<u32>) -> Did {
    Did::Step("ReadBatch", TraceMap::new().with("rows", text(rows)))
}

fn read_back(complete: bool) -> Did {
    if complete {
        Did::Step("ReadBack", TraceMap::new())
    } else {
        Did::Failed
    }
}

fn committed(stored: bool) -> Did {
    Did::Ended("Commit", TraceMap::new().with("stored", stored))
}

impl<'a> World<'a> {
    fn is_chain(&self) -> bool {
        self.stream == CHAIN
    }

    async fn line(&self, event: &str, args: TraceMap) -> TestResult {
        let mut record = TraceRecord::new(MODEL, self.stream, event);
        record.args = args;
        record.state = self.state().await?;
        self.sink.emit(record).await;
        Ok(())
    }

    async fn state(&self) -> Result<TraceMap, Failure> {
        let pool = &self.fixture.base.pool;
        let stored: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM baukit_audit_archive_segments WHERE status = 'stored'",
        )
        .fetch_all(pool)
        .await?;
        let stored = stored
            .iter()
            .map(|id| self.number(*id))
            .collect::<Result<_, _>>()?;
        let state = TraceMap::new().with("stored", text(&stored)).with(
            "objects",
            u32::try_from(objects(&self.fixture.store).len())?,
        );
        if self.is_chain() {
            let hot = self.fixture.base.rows(self.key).await?;
            let hot = hot
                .iter()
                .map(|entry| u32::try_from(entry.seq))
                .collect::<Result<_, _>>()?;
            let anchor: Option<i64> = sqlx::query_scalar(
                "SELECT anchor_seq FROM baukit_audit_heads WHERE tenant_id = $1",
            )
            .bind(self.key.text())
            .fetch_optional(pool)
            .await?;
            return Ok(state
                .with("hot", text(&hot))
                .with("anchor", anchor.unwrap_or(1)));
        }
        let hot: Vec<Uuid> = sqlx::query_scalar("SELECT target_id FROM baukit_activity_entries")
            .fetch_all(pool)
            .await?;
        let hot = hot
            .into_iter()
            .map(entry_of)
            .collect::<Result<BTreeSet<_>, _>>()?;
        let keyed: Vec<Uuid> = sqlx::query_scalar(
            "SELECT feed.owner_id FROM baukit_activity_feeds AS feed \
             JOIN baukit_activity_feed_keys AS key ON key.feed = feed.feed",
        )
        .fetch_all(pool)
        .await?;
        let keyed = keyed
            .into_iter()
            .map(|owner| Ok(user_of(entry_of(owner)?)))
            .collect::<Result<BTreeSet<_>, Failure>>()?;
        let keyed: Vec<&str> = keyed.into_iter().collect();
        Ok(state.with("hot", text(&hot)).with("keyed", keyed.join(" ")))
    }

    fn number(&self, segment: Uuid) -> Result<u32, Failure> {
        self.numbers
            .get(&segment)
            .copied()
            .ok_or_else(|| "an unknown segment".into())
    }

    async fn rows(&self) -> Result<BTreeMap<Uuid, Row>, sqlx::Error> {
        let rows: Vec<(Uuid, String, Vec<String>)> = sqlx::query_as(
            "SELECT segment.id, segment.status, \
               coalesce(array_agg(object.part) FILTER (WHERE object.part <> 'headers'), '{}') \
             FROM baukit_audit_archive_segments AS segment \
             LEFT JOIN baukit_audit_archive_objects AS object ON object.segment = segment.id \
             GROUP BY segment.id",
        )
        .fetch_all(&self.fixture.base.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(id, status, parts)| {
                let parts = parts.into_iter().collect();
                (id, Row { status, parts })
            })
            .collect())
    }

    /// Writes a line for everything that changed in the archive since `before`. The code changes many rows
    /// at once, so only the last line carries the state.
    async fn removed(&mut self, before: &BTreeMap<Uuid, Row>) -> TestResult {
        let after = self.rows().await?;
        let mut ordered: Vec<(u32, &Uuid, &Row)> = Vec::new();
        for (id, row) in before {
            let first = self.batches.get(id).and_then(BTreeSet::first);
            ordered.push((first.copied().unwrap_or(0), id, row));
        }
        ordered.sort_by_key(|(first, _, _)| *first);
        let mut lines: Vec<(&'static str, TraceMap)> = Vec::new();
        for (_, id, row) in ordered {
            let args = TraceMap::new().with("segment", self.number(*id)?);
            let now = after.get(id);
            let status = now.map_or("gone", |now| now.status.as_str());
            if row.status == "writing" && status != "writing" {
                lines.push(("GiveUp", args.clone()));
            }
            if let Some(now) = now.filter(|now| now.status == "stored" && row.status == "stored") {
                for part in row.parts.difference(&now.parts) {
                    let class = if part == "security" { "short" } else { "long" };
                    for event in ["MarkPayload", "DeletePayload"] {
                        lines.push((event, args.clone().with("class", class)));
                    }
                }
            }
            if row.status == "stored" && status != "stored" {
                lines.push(("EndSegment", args.clone()));
            }
            if holds_no_object(status) && !holds_no_object(&row.status) {
                lines.push(("DeleteObjects", args.clone()));
            }
            if status == "gone" {
                lines.push(("DeleteRow", args));
            }
        }
        let count = lines.len();
        for (index, (event, args)) in lines.into_iter().enumerate() {
            let last = index + 1 == count;
            self.removals.insert(event);
            let args = args.with("last", last);
            if last {
                self.line(event, args).await?;
            } else {
                let mut record = TraceRecord::new(MODEL, self.stream, event);
                record.args = args;
                self.sink.emit(record).await;
            }
        }
        Ok(())
    }

    async fn write(&mut self) -> TestResult {
        let entry = match self.written.last() {
            Some(last) => last + 1,
            None => 1,
        };
        if entry > ENTRIES || self.erased.contains(user_of(entry)) {
            return Ok(());
        }
        let age = i64::from(FIRST_AGE - entry);
        let odd = entry % 2 == 1;
        if self.is_chain() {
            let person = u128::from(entry);
            let event = if odd { login(person) } else { exported(person) };
            self.fixture.base.append(TENANT, &event, age).await?;
        } else {
            let owner = if odd { OWNER } else { OTHER };
            self.fixture.record(owner, entry.into(), age).await?;
        }
        self.written.insert(entry);
        self.line("Write", TraceMap::new().with("entry", entry))
            .await?;
        self.expire_passed().await
    }

    async fn expire(&mut self, entries: impl IntoIterator<Item = u32>) -> TestResult {
        for entry in entries {
            if self.written.contains(&entry) && self.expired.insert(entry) {
                self.line("Expire", TraceMap::new().with("entry", entry))
                    .await?;
            }
        }
        Ok(())
    }

    async fn expire_passed(&mut self) -> TestResult {
        let [odd, even] = self.ends;
        self.expire((1..=ENTRIES).filter(|entry| *entry <= if entry % 2 == 1 { odd } else { even }))
            .await
    }

    /// Ends the period of some entries. The activity log has one fixed period, so there the time of a whole
    /// segment moves.
    async fn pass_time(&mut self) -> TestResult {
        if self.is_chain() {
            let class = self.rng.index(2);
            let add = 1 + u32::try_from(self.rng.below(3))?;
            if let Some(end) = self.ends.get_mut(class) {
                *end = (*end + add).min(ENTRIES);
            }
            return self.expire_passed().await;
        }
        let rows = self.rows().await?;
        let stored: Vec<Uuid> = rows
            .iter()
            .filter(|(_, row)| row.status == "stored")
            .map(|(id, _)| *id)
            .collect();
        let Some(segment) = stored.get(self.rng.index(stored.len())).copied() else {
            return Ok(());
        };
        self.update(&[segment], "last_at = now() - interval '401 days'")
            .await?;
        let entries = self.batches.get(&segment).cloned().unwrap_or_default();
        self.expire(entries).await
    }

    async fn update(&self, segments: &[Uuid], set: &str) -> TestResult {
        if segments.is_empty() {
            return Ok(());
        }
        let ids: Vec<String> = segments.iter().map(|id| format!("'{id}'")).collect();
        let sql = format!(
            "UPDATE baukit_audit_archive_segments SET {set} WHERE id IN ({})",
            ids.join(", ")
        );
        self.fixture
            .base
            .unguarded("baukit_audit_archive_segments", &sql)
            .await
    }

    async fn erase(&mut self) -> TestResult {
        let (user, owner) = if self.rng.chance(1, 2) {
            ("u1", OWNER)
        } else {
            ("u2", OTHER)
        };
        if self.is_chain() || !self.erased.insert(user) {
            return Ok(());
        }
        self.fixture.log.forget(owner).await?;
        self.line("Erase", TraceMap::new().with("user", user)).await
    }

    fn live(&self, segment: Uuid) -> bool {
        let mut workers = self.workers.values();
        workers.any(|worker| worker.segment == segment)
    }

    async fn work(&mut self, name: &'static str) -> TestResult {
        let Some(mut worker) = self.workers.remove(name) else {
            return self.begin(name).await;
        };
        if self.faults < FAULTS && self.rng.chance(1, 8) {
            self.faults += 1;
            drop(worker);
            return self
                .line("Crash", TraceMap::new().with("worker", name))
                .await;
        }
        if self.faults < FAULTS && worker.work.writes_next() && self.rng.chance(1, 6) {
            self.fixture.store.delay_next_put();
        }
        let rows = 1 + i64::try_from(self.rng.below(3))?;
        let did = worker.work.step(rows).await?;
        match did {
            Did::Step(event, args) => {
                if let Some(rows) = args.iter().find(|(key, _)| *key == "rows") {
                    self.batches.insert(worker.segment, numbers_in(rows.1)?);
                }
                self.workers.insert(name, worker);
                self.line(event, args.with("worker", name)).await
            }
            Did::Ended(event, args) => self.line(event, args.with("worker", name)).await,
            Did::Failed => {
                self.faults += 1;
                self.line("Crash", TraceMap::new().with("worker", name))
                    .await?;
                let before = self.rows().await?;
                worker.work.give_up().await?;
                self.removed(&before).await
            }
        }
    }

    async fn begin(&mut self, name: &'static str) -> TestResult {
        if self
            .state()
            .await?
            .iter()
            .any(|(key, value)| key == "hot" && *value == "".into())
        {
            return Ok(());
        }
        let before = self.rows().await?;
        let writing: Vec<Uuid> = before
            .iter()
            .filter(|(_, row)| row.status == "writing")
            .map(|(id, _)| *id)
            .collect();
        let takes_over = writing.iter().any(|segment| self.live(*segment));
        let passes = self.rng.chance(1, 2) && (!takes_over || self.faults < FAULTS);
        if passes {
            self.update(&writing, "deadline = now() - interval '1 second'")
                .await?;
        }
        let fixture = self.fixture;
        let blocked: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM baukit_audit_archive_segments \
             WHERE status = 'writing' AND deadline > now())",
        )
        .fetch_one(&fixture.base.pool)
        .await?;
        let work = if self.is_chain() {
            let tables = &fixture.base.tables;
            ChainRun::begin(tables, &fixture.stores, &SystemClock, self.key)
                .await?
                .map(|run| {
                    Work::Chain(ChainWork {
                        run,
                        batch: None,
                        written: false,
                    })
                })
        } else {
            ActivityRun::begin(
                &fixture.tables,
                &fixture.stores,
                &fixture.keys,
                &SystemClock,
            )
            .await?
            .map(|run| {
                Work::Activity(ActivityWork {
                    run,
                    feeds: None,
                    sealed: None,
                    written: false,
                })
            })
        };
        assert_eq!(work.is_some(), !blocked);
        let Some(work) = work else {
            return Ok(());
        };
        let segment: Uuid = sqlx::query_scalar(
            "SELECT id FROM baukit_audit_archive_segments WHERE status = 'writing'",
        )
        .fetch_one(&fixture.base.pool)
        .await?;
        self.faults += u32::from(takes_over);
        let number = u32::try_from(self.numbers.len())? + 1;
        self.numbers.insert(segment, number);
        self.workers.insert(name, Worker { work, segment });
        let args = TraceMap::new().with("worker", name).with("segment", number);
        self.line("Begin", args).await
    }

    /// No put of a run can arrive after the grace period, so the late ones land first.
    async fn pass_grace(&self) -> TestResult {
        self.fixture.store.land_delayed_puts();
        let rows = self.rows().await?;
        let ended: Vec<Uuid> = rows.keys().copied().filter(|id| !self.live(*id)).collect();
        self.update(&ended, "deadline = now() - interval '25 hours'")
            .await
    }

    async fn clean(&mut self) -> TestResult {
        let [odd, even] = self.ends;
        let policy = RetentionPolicy::default()
            .with_days(DataClass::Security, i64::from(FIRST_AGE - odd))?
            .with_days(DataClass::Privacy, i64::from(FIRST_AGE - even))?;
        let cleanup = Cleanup {
            tables: CleanupTables::new(self.fixture.base.pool.clone()),
            stores: &self.fixture.stores,
            policy,
            clock: &SystemClock,
        };
        let before = self.rows().await?;
        match self.rng.index(5) {
            0 => drop(cleanup.tables.give_up_overdue().await?),
            1 => assert_eq!(cleanup.delete_payloads().await?.refused, 0),
            2 => cleanup.end_segments().await?,
            3 => assert_eq!(cleanup.delete_segments().await?.refused, 0),
            _ => drop(cleanup.tables.forget_emptied().await?),
        }
        self.removed(&before).await
    }

    async fn step(&mut self) -> TestResult {
        match self.rng.below(20) {
            0..=2 => self.write().await,
            3 => self.pass_time().await,
            4 if self.written.len() > 2 => self.erase().await,
            5 | 6 => self.pass_grace().await,
            7..=10 => self.clean().await,
            drawn => self.work(if drawn % 2 == 0 { "w1" } else { "w2" }).await,
        }
    }
}

fn numbers_in(value: &baukit_trace::TraceValue) -> Result<BTreeSet<u32>, Failure> {
    let baukit_trace::TraceValue::Str(text) = value else {
        return Err("rows are a text".into());
    };
    Ok(text
        .split(' ')
        .map(str::parse)
        .collect::<Result<BTreeSet<u32>, _>>()?)
}

async fn write_traces(stream: &'static str, removals: &[&str]) -> TestResult {
    let mut seen = BTreeSet::new();
    for seed in 0..SEEDS {
        seen.extend(write_trace(stream, seed).await?);
    }
    for removal in removals {
        assert!(seen.contains(removal), "no seed has {removal}");
    }
    Ok(())
}

async fn write_trace(stream: &'static str, seed: u64) -> Result<BTreeSet<&'static str>, Failure> {
    let fixture = ActivityFixture::new().await?;
    let key = main_of(TENANT)?;
    let run = TraceRun::new(&format!("audit_archive_{stream}"), seed)?;
    let mut world = World {
        fixture: &fixture,
        key: &key,
        stream,
        sink: SelectedTraceSink::from_env(run),
        rng: DifferentialRng::new(seed),
        workers: BTreeMap::new(),
        numbers: BTreeMap::new(),
        batches: BTreeMap::new(),
        written: BTreeSet::new(),
        expired: BTreeSet::new(),
        erased: BTreeSet::new(),
        ends: [0, 0],
        faults: 0,
        removals: BTreeSet::new(),
    };
    for _ in 0..STEPS {
        world.step().await?;
    }
    world.sink.finish().await?;
    let keys: Vec<String> =
        sqlx::query_scalar("SELECT id::text FROM baukit_audit_archive_segments")
            .fetch_all(&fixture.base.pool)
            .await?;
    for object in objects(&fixture.store) {
        assert!(keys.iter().any(|segment| object.as_str().contains(segment)));
    }
    Ok(world.removals)
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn audit_archive_chain_trace_matches_the_model() -> TestResult {
    write_traces(CHAIN, &CHAIN_REMOVALS).await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn audit_archive_activity_trace_matches_the_model() -> TestResult {
    write_traces(ACTIVITY, &ACTIVITY_REMOVALS).await
}
