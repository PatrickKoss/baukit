//! Docker-gated tests that a store serves one database and no copy of it. A copy keeps its own rows of the
//! claims, so a test changes between the original and a copy by changing these rows.

use super::*;
use crate::{
    MemoryArchiveStore,
    archive_job::{
        fixture::{
            Fixture, LyingStore, RefusingStore, ReplacingStore, TestResult, main_of, objects, one,
        },
        service::AuditArchive,
    },
};

const STORE: &str = "first";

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
    Delete,
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_claim_that_stops_after_any_step_is_completed_by_the_next_run() -> TestResult {
    for runs in 0..3 {
        for crash in [Crash::Value, Crash::Put, Crash::Record, Crash::Delete] {
            let world = World::new().await?;
            let table = world.table();
            world.reach(Taken::Bound).await?;
            for _ in 0..runs {
                world.run().await?;
            }
            let number = table.load(STORE).await?.number;
            let value = table.propose(STORE, number).await?.ok_or("proposed")?;
            if !matches!(crash, Crash::Value) {
                put(&world.store, &claim_key(number + 1)?, value).await?;
            }
            if matches!(crash, Crash::Record | Crash::Delete) {
                assert!(table.record(STORE, number, value).await?);
            }
            if matches!(crash, Crash::Delete) {
                let stores = one(&world.store);
                let named = stores.all().next().ok_or("no store")?;
                let ownership = Ownership::new(table.clone(), &stores);
                let owner = table.load(STORE).await?.owner;
                assert!(ownership.mark_claimed(named, owner).await);
                world.store.delete(&claim_key(number)?).await?;
            }

            world.run().await?;

            let last = format!("owner/run-{}", table.load(STORE).await?.number);
            assert_eq!(
                world.keys(),
                [CLAIMED, DATABASE, last.as_str()],
                "{runs} runs, {crash:?}"
            );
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
async fn claims_that_a_lock_keeps_stop_no_run_and_still_stop_a_copy() -> TestResult {
    let world = World::new().await?;
    let store = RefusingStore::default();
    store.refuse(["owner/".to_owned()]);
    world.run_on(&store).await?;
    world.copy("copied").await?;
    for _ in 0..3 {
        world.run_on(&store).await?;
    }
    assert!(store.inner.keys().contains(&claim_key(1)?));

    world.change("original", "copied").await?;

    let copy = world.run_on(&store).await;
    assert!(refused(&copy), "{copy:?}");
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
    for _ in 0..5 {
        let workers = [(); 2].map(|()| Ownership::new(world.table(), &stores));
        let [first, second] = &workers;
        tokio::try_join!(first.start(), second.start())?;
    }
    let last = world.table().load(STORE).await?.number;
    assert_eq!(
        world.keys(),
        [CLAIMED, DATABASE, &format!("owner/run-{last}")]
    );
    Ok(())
}
