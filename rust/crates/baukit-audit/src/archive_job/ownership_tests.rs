//! Docker-gated tests that a store serves one database and no copy of it. A copy keeps its own rows of the
//! claims, so a test changes between the original and a copy by changing these rows.

use std::{
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use super::*;
use crate::{
    ArchivePart, MemoryArchiveStore,
    archive_job::{
        fixture::{
            Fixture, LyingStore, RefusingStore, ReplacingStore, TestResult, main_of, objects, one,
        },
        service::AuditArchive,
    },
};

const STORE: &str = "first";
/// Enough to close two blocks of claims and to delete them.
const MOST_CLAIMS: u32 = 250;

struct World {
    fixture: Fixture,
    store: MemoryArchiveStore,
}

/// A moment at which somebody can copy the database.
#[derive(Clone, Copy, Debug)]
enum Taken {
    BeforeTheFirstRun,
    Bound,
    WithTheFirstValue,
    AfterRuns(u32),
    WithTheNextValue,
}

impl World {
    async fn new() -> Result<Self, Box<dyn std::error::Error>> {
        Ok(Self {
            fixture: Fixture::new().await?,
            store: MemoryArchiveStore::new(),
        })
    }

    fn table(&self) -> OwnerTable {
        OwnerTable::new(self.fixture.pool.clone())
    }

    async fn run(&self) -> Result<(), AuditArchiveError> {
        self.run_on(&self.store).await
    }

    async fn run_on<S: ArchiveStore + Clone>(&self, store: &S) -> Result<(), AuditArchiveError> {
        Ownership::new(self.table(), &one(store)).start().await
    }

    /// Claims until the claims up to `number` are deleted.
    async fn run_until_forgotten(&self, number: i64) -> TestResult {
        self.run_until(|binding| binding.forgotten_to >= number)
            .await
    }

    async fn run_until(&self, done: impl Fn(&Binding) -> bool) -> TestResult {
        for _ in 0..MOST_CLAIMS {
            if done(&self.table().load(STORE).await?) {
                return Ok(());
            }
            self.run().await?;
        }
        Err("the claims do not get there".into())
    }

    async fn sql(&self, sql: String) -> TestResult {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&self.fixture.pool)
            .await?;
        Ok(())
    }

    /// Copies the database as it is now.
    async fn copy(&self, name: &str) -> TestResult {
        self.sql(format!(
            "CREATE TABLE {name} AS TABLE baukit_audit_archive_owners"
        ))
        .await
    }

    /// Keeps the rows of the database `from` and goes on as `to`.
    async fn change(&self, from: &str, to: &str) -> TestResult {
        self.sql(format!(
            "DROP TABLE IF EXISTS {from}; CREATE TABLE {from} AS TABLE baukit_audit_archive_owners; \
             DELETE FROM baukit_audit_archive_owners; \
             INSERT INTO baukit_audit_archive_owners SELECT * FROM {to};"
        ))
        .await
    }

    async fn reach(&self, moment: Taken) -> TestResult {
        let table = self.table();
        let first = table.load(STORE).await?;
        match moment {
            Taken::BeforeTheFirstRun => {}
            Taken::Bound | Taken::WithTheFirstValue => {
                let key = ArchiveKey::new(DATABASE)?;
                put(&self.store, &key, first.owner).await?;
                table.bind(STORE).await?;
                if matches!(moment, Taken::WithTheFirstValue) {
                    table.propose(STORE, 0).await?;
                }
            }
            Taken::AfterRuns(runs) => {
                for _ in 0..runs {
                    self.run().await?;
                }
            }
            Taken::WithTheNextValue => {
                self.run().await?;
                let number = table.load(STORE).await?.number;
                table.propose(STORE, number).await?;
            }
        }
        Ok(())
    }

    async fn moments() -> Result<Vec<(Taken, Self)>, Box<dyn std::error::Error>> {
        let mut worlds = Vec::new();
        for moment in [
            Taken::BeforeTheFirstRun,
            Taken::Bound,
            Taken::WithTheFirstValue,
            Taken::AfterRuns(1),
            Taken::AfterRuns(3),
            Taken::WithTheNextValue,
        ] {
            let world = Self::new().await?;
            world.reach(moment).await?;
            worlds.push((moment, world));
        }
        Ok(worlds)
    }

    fn keys(&self) -> Vec<String> {
        let keys = self.store.keys();
        keys.iter().map(|key| key.as_str().to_owned()).collect()
    }

    /// What the store keeps after a claim that nothing disturbed.
    async fn kept(&self) -> Result<Vec<String>, AuditArchiveError> {
        let binding = self.table().load(STORE).await?;
        let claims = binding.forgotten_to + 1..=binding.number;
        let ends = (1..).map(|block| block * CLAIMS_PER_BLOCK);
        let closed = ends.take_while(|end| *end < binding.number);
        let mut keys: Vec<String> = claims
            .map(|number| format!("owner/run-{number}"))
            .chain(closed.map(|end| format!("owner/closed-to-{end}")))
            .chain([DATABASE.to_owned()])
            .collect();
        keys.sort();
        Ok(keys)
    }
}

fn refused(run: &Result<(), AuditArchiveError>) -> bool {
    matches!(run, Err(AuditArchiveError::NotTheOwner { .. }))
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_copy_stops_when_the_original_ran_since() -> TestResult {
    for (moment, world) in World::moments().await? {
        world.copy("copied").await?;
        for runs in 1..4 {
            world.run().await?;
            world.change("original", "copied").await?;
            for _ in 0..2 {
                let copy = world.run().await;
                assert!(refused(&copy), "{moment:?}, {runs} runs: {copy:?}");
            }
            world.change("copied", "original").await?;
        }
        world.run().await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn only_one_goes_on_when_the_copy_ran_first() -> TestResult {
    for (moment, world) in World::moments().await? {
        world.copy("copied").await?;
        world.change("original", "copied").await?;
        world.run().await?;
        world.change("copied", "original").await?;

        let original = world.run().await;
        assert!(refused(&original), "{moment:?}: {original:?}");

        world.change("original", "copied").await?;
        world.run().await?;
    }
    Ok(())
}

/// The last step that a claim finished.
#[derive(Clone, Copy, Debug)]
enum Crash {
    Value,
    Put,
    Record,
    Marker,
    Delete,
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_claim_that_stops_after_any_step_is_completed_by_the_next_run() -> TestResult {
    for before in [0, 1, CLAIMS_PER_BLOCK] {
        for crash in [
            Crash::Value,
            Crash::Put,
            Crash::Record,
            Crash::Marker,
            Crash::Delete,
        ] {
            let world = World::new().await?;
            let table = world.table();
            world.reach(Taken::Bound).await?;
            world.run_until(|binding| binding.number >= before).await?;
            let binding = table.load(STORE).await?;
            let number = binding.number;
            let value = table.propose(STORE, number).await?.ok_or("proposed")?;
            if !matches!(crash, Crash::Value) {
                put(&world.store, &claim_key(number + 1)?, value).await?;
            }
            if matches!(crash, Crash::Record | Crash::Marker | Crash::Delete) {
                assert!(table.record(STORE, number, value).await?);
            }
            if number >= CLAIMS_PER_BLOCK && matches!(crash, Crash::Marker | Crash::Delete) {
                let stores = one(&world.store);
                let named = stores.all().next().ok_or("no store")?;
                assert!(close_block(named, CLAIMS_PER_BLOCK, binding.owner).await?);
                if matches!(crash, Crash::Delete) {
                    world.store.delete(&claim_key(1)?).await?;
                }
            }

            world.run().await?;
            assert_eq!(world.keys(), world.kept().await?, "{before}, {crash:?}");
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_claim_whose_answer_got_lost_counts() -> TestResult {
    let world = World::new().await?;
    let store = LyingStore {
        about_claims: true,
        loses_answers: true,
        ..LyingStore::default()
    };
    for _ in 0..3 {
        world.run_on(&store).await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_claim_that_did_not_arrive_is_made_again() -> TestResult {
    let world = World::new().await?;
    world.run().await?;
    let stores = one(&world.store);
    let ownership = Ownership::new(world.table(), &stores);

    world.store.delay_next_put();
    let failed = ownership.claim().await;
    assert!(
        matches!(&failed, Err(error) if error.is_store_failure()),
        "{failed:?}"
    );

    world.run().await?;
    world.store.land_delayed_puts();
    world.run().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_put_that_arrives_after_its_claim_is_deleted_lets_no_copy_go_on() -> TestResult {
    let world = World::new().await?;
    world.reach(Taken::Bound).await?;
    let stores = one(&world.store);
    world.store.delay_next_put();
    let failed = Ownership::new(world.table(), &stores).claim().await;
    assert!(
        matches!(&failed, Err(error) if error.is_store_failure()),
        "{failed:?}"
    );
    let table = world.table();
    let value = table.load(STORE).await?.next_value.ok_or("no value")?;
    put(&world.store, &claim_key(1)?, value).await?;
    assert!(table.record(STORE, 0, value).await?);
    world.copy("copied").await?;
    world.run_until_forgotten(2).await?;
    world.store.land_delayed_puts();
    assert!(world.keys().contains(&"owner/run-1".to_owned()));

    world.change("original", "copied").await?;
    let copy = world.run().await;
    assert!(refused(&copy), "{copy:?}");

    world.change("copied", "original").await?;
    world.run().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn claims_that_a_lock_keeps_stop_no_run_and_still_stop_a_copy() -> TestResult {
    let world = World::new().await?;
    let store = RefusingStore::default();
    store.refuse(["owner/".to_owned()]);
    world.run_on(&store).await?;
    world.copy("copied").await?;
    for _ in 0..2 * CLAIMS_PER_BLOCK {
        world.run_on(&store).await?;
    }
    let binding = world.table().load(STORE).await?;
    assert_eq!(binding.forgotten_to, 0);
    let keys = store.inner.keys();
    for number in 1..=binding.number {
        assert!(keys.contains(&claim_key(number)?), "{number}");
    }

    world.change("original", "copied").await?;
    let copy = world.run_on(&store).await;
    assert!(refused(&copy), "{copy:?}");

    world.change("copied", "original").await?;
    store.refuse([]);
    world.run_on(&store).await?;
    let deleted = world.table().load(STORE).await?.forgotten_to;
    assert_eq!(deleted, i64::try_from(MAX_FORGOTTEN)?);
    assert!(!store.inner.keys().contains(&claim_key(deleted)?));
    Ok(())
}

/// Fails every put of a marker, or lets another worker claim for a while before a put of a claim arrives.
#[derive(Clone, Default)]
struct DisturbedStore {
    inner: MemoryArchiveStore,
    refuses_markers: bool,
    other_worker: Option<OwnerTable>,
    overtaken: Arc<AtomicBool>,
}

impl ArchiveStore for DisturbedStore {
    async fn put(&self, key: &ArchiveKey, body: Bytes) -> Result<(), ArchiveError> {
        if self.refuses_markers && key.as_str().starts_with("owner/closed-") {
            return Err(ArchiveError::Unavailable("no marker".into()));
        }
        if let Some(table) = &self.other_worker
            && key.as_str().starts_with("owner/run-")
            && !self.overtaken.swap(true, Ordering::SeqCst)
        {
            let stores = one(&self.inner);
            let other = Ownership::new(table.clone(), &stores);
            for _ in 0..MOST_CLAIMS {
                other
                    .claim()
                    .await
                    .map_err(|error| ArchiveError::Unavailable(Box::new(error)))?;
            }
        }
        self.inner.put(key, body).await
    }

    async fn read_range(
        &self,
        key: &ArchiveKey,
        range: Range<u64>,
    ) -> Result<ArchivePart, ArchiveError> {
        self.inner.read_range(key, range).await
    }

    async fn delete(&self, key: &ArchiveKey) -> Result<(), ArchiveError> {
        self.inner.delete(key).await
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn no_claim_goes_while_the_store_takes_no_marker() -> TestResult {
    let world = World::new().await?;
    let store = DisturbedStore {
        inner: world.store.clone(),
        refuses_markers: true,
        ..DisturbedStore::default()
    };
    for _ in 0..=CLAIMS_PER_BLOCK + 1 {
        world.run_on(&store).await?;
    }
    assert_eq!(world.table().load(STORE).await?.forgotten_to, 0);
    assert!(world.keys().contains(&"owner/run-1".to_owned()));

    world.run_until_forgotten(CLAIMS_PER_BLOCK).await?;
    assert_eq!(world.keys(), world.kept().await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_worker_that_others_overtook_by_blocks_goes_on() -> TestResult {
    let world = World::new().await?;
    world.run().await?;
    let store = DisturbedStore {
        inner: world.store.clone(),
        other_worker: Some(world.table()),
        ..DisturbedStore::default()
    };
    let before = world.table().load(STORE).await?.number;

    world.run_on(&store).await?;

    let after = world.table().load(STORE).await?;
    assert!(after.forgotten_to > before + 1, "{after:?}");
    assert_eq!(after.number, before + i64::from(MOST_CLAIMS) + 2);
    let mut kept = world.kept().await?;
    kept.push(format!("owner/run-{}", before + 1));
    kept.sort();
    assert_eq!(world.keys(), kept);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_copy_stops_when_the_original_closed_blocks_since() -> TestResult {
    let world = World::new().await?;
    let mut copies = Vec::new();
    for moment in [
        Taken::BeforeTheFirstRun,
        Taken::WithTheFirstValue,
        Taken::AfterRuns(1),
        Taken::WithTheNextValue,
    ] {
        world.reach(moment).await?;
        copies.push(format!("copied_{}", copies.len()));
        world.copy(copies.last().ok_or("no copy")?).await?;
    }
    for number in [
        CLAIMS_PER_BLOCK - 1,
        CLAIMS_PER_BLOCK,
        CLAIMS_PER_BLOCK + 1,
        CLAIMS_PER_BLOCK + 2,
    ] {
        world.run_until(|binding| binding.number >= number).await?;
        copies.push(format!("copied_{}", copies.len()));
        world.copy(copies.last().ok_or("no copy")?).await?;
    }
    world.run_until_forgotten(2 * CLAIMS_PER_BLOCK).await?;

    world.change("original", "copied_0").await?;
    for copied in &copies {
        world.change("last_copy", copied).await?;
        for _ in 0..2 {
            let copy = world.run().await;
            assert!(refused(&copy), "{copied}: {copy:?}");
        }
    }
    world.change("last_copy", "original").await?;
    world.run().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_store_that_replaces_an_object_gets_nothing() -> TestResult {
    let fixture = Fixture::new().await?;
    let all = fixture.mixed_chain("tenant-a").await?;
    let store = ReplacingStore::default();

    let archive = fixture.archive(one(&store)).await?;
    for failed in [
        archive.archive_chains().await.err(),
        archive.remove_expired().await.err(),
    ] {
        assert!(
            matches!(failed, Some(AuditArchiveError::ReplacesObjects(_))),
            "{failed:?}"
        );
    }

    assert_eq!(objects(&store.inner), []);
    assert_eq!(fixture.rows(&main_of("tenant-a")?).await?, all);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_store_of_another_database_and_an_emptied_store_stop_the_archive() -> TestResult {
    let world = World::new().await?;
    let fixture = &world.fixture;
    let all = fixture.mixed_chain("tenant-a").await?;
    let keeps_all = async |archive: AuditArchive<MemoryArchiveStore>| -> TestResult {
        for failed in [
            archive.archive_chains().await.err(),
            archive.remove_expired().await.err(),
        ] {
            assert!(failed.is_some_and(|error| error.is_refusal()));
        }
        assert_eq!(fixture.rows(&main_of("tenant-a")?).await?, all);
        Ok(())
    };
    world.run().await?;

    let empty = MemoryArchiveStore::new();
    keeps_all(fixture.archive(one(&empty)).await?).await?;
    assert_eq!(empty.keys(), []);

    world
        .sql("DELETE FROM baukit_audit_archive_owners".to_owned())
        .await?;
    let before = world.store.keys();
    keeps_all(fixture.archive(one(&world.store)).await?).await?;
    assert_eq!(world.store.keys(), before);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_database_that_moved_waits_before_it_claims() -> TestResult {
    let world = World::new().await?;
    let fixture = &world.fixture;
    let all = fixture.mixed_chain("tenant-a").await?;
    world.run().await?;
    let before = world.store.keys();
    world
        .sql("UPDATE baukit_audit_archive_owners SET origin = 'another cluster'".to_owned())
        .await?;
    let archive = fixture.archive(one(&world.store)).await?;

    for _ in 0..2 {
        let waiting = archive.archive_chains().await;
        let Err(AuditArchiveError::Waiting { until }) = waiting else {
            return Err(format!("does not wait: {waiting:?}").into());
        };
        let hours = until.duration_since(fixture.now).as_hours();
        assert!((35..=36).contains(&hours), "{hours}");
    }
    assert_eq!(world.store.keys(), before);
    assert_eq!(fixture.rows(&main_of("tenant-a")?).await?, all);

    world
        .sql("UPDATE baukit_audit_archive_owners SET waits_until = now()".to_owned())
        .await?;
    assert_eq!(archive.archive_chains().await?.segments, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn two_workers_of_one_database_both_claim() -> TestResult {
    let world = World::new().await?;
    let stores = one(&world.store);
    for _ in 0..CLAIMS_PER_BLOCK {
        let workers = [(); 2].map(|()| Ownership::new(world.table(), &stores));
        let [first, second] = &workers;
        tokio::try_join!(first.start(), second.start())?;
    }
    assert_eq!(world.keys(), world.kept().await?);
    Ok(())
}
