//! Docker-gated runs of the archive job over good and bad chains, written as traces for `models/ArchiveHoldBack`.

use baukit_test::DifferentialRng;
use baukit_trace::{SelectedTraceSink, TraceRecord, TraceRun, TraceSink as _};

use super::*;
use crate::archive_job::fixture::{
    Fixture, OLD_DAYS, RefusingStore, TestResult, exported, login, main_of, one,
};

const MODEL: &str = "ArchiveHoldBack";
const SEEDS: u64 = 12;
/// `Chains`, `Attempts` and `Limit` of the trace config.
const CHAINS: u32 = 7;
const RUNS_A_DAY: usize = 2;
const LIMIT: usize = 3;
const DAYS: usize = 3;

struct World {
    fixture: Fixture,
    archive: AuditArchive<RefusingStore>,
    recorder: trace::Recorder,
    bad: Vec<bool>,
}

impl World {
    /// Chain 1 has the oldest entry. The store never takes the class of the entries in the bad chains.
    async fn new(bad: Vec<bool>) -> Result<Self, Box<dyn std::error::Error>> {
        let fixture = Fixture::new().await?;
        let recorder = trace::Recorder::new(MODEL, "job");
        for (number, bad) in (1..).zip(&bad) {
            let event = if *bad { login(1) } else { exported(1) };
            let tenant = tenant(number);
            let days = OLD_DAYS - i64::from(number);
            fixture.append(&tenant, &event, days).await?;
            assert_eq!(
                recorder.number(&main_of(&tenant)?.text()),
                i64::from(number)
            );
        }
        let store = RefusingStore::default();
        store.silence(["/security".to_owned()]);
        Ok(Self {
            archive: fixture.archive(one(&store)).await?,
            fixture,
            recorder,
            bad,
        })
    }

    async fn day(&self) -> TestResult {
        for _ in 0..RUNS_A_DAY {
            let archiving = self.archive.archive_chains_partly();
            self.recorder.during(archiving).await?;
        }
        sqlx::query("UPDATE baukit_audit_archive_chains SET not_before = '-infinity'")
            .execute(&self.fixture.pool)
            .await?;
        self.recorder
            .add(TraceRecord::new(MODEL, "clock", "NextDay"));
        Ok(())
    }

    async fn write(&self, seed: u64) -> TestResult {
        let sink = SelectedTraceSink::from_env(TraceRun::new("archive_hold_back", seed)?);
        for line in self.recorder.take() {
            sink.emit(line).await;
        }
        sink.finish().await?;
        Ok(())
    }
}

fn tenant(number: u32) -> String {
    format!("tenant-{number}")
}

/// The first seeds have no bad chain, only bad ones, and as many old bad ones as end a run.
fn bad_chains(seed: u64) -> Vec<bool> {
    let mut rng = DifferentialRng::new(seed);
    (1..=CHAINS)
        .map(|number| match seed {
            0 => false,
            1 => true,
            2 => number <= 3,
            _ => rng.chance(1, 2),
        })
        .collect()
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn archive_hold_back_trace_matches_the_model() -> TestResult {
    for seed in 0..SEEDS {
        let world = World::new(bad_chains(seed)).await?;
        for _ in 0..DAYS {
            world.day().await?;
        }
        world.write(seed).await?;
        let bad = world.bad.iter().filter(|bad| **bad).count();
        for (number, is_bad) in (1..).zip(&world.bad) {
            let left = world.fixture.rows(&main_of(&tenant(number))?).await?;
            let had_a_turn = bad < LIMIT * RUNS_A_DAY;
            if *is_bad {
                assert!(!left.is_empty(), "seed {seed}, chain {number}");
            } else if had_a_turn {
                assert_eq!(left, [], "seed {seed}, chain {number}");
            }
        }
    }
    Ok(())
}
