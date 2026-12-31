#![cfg(test)]
//! Holds `InMemoryConsentStore` equal to `PostgresConsentStore` on generated command streams.

use baukit_data_subject::consent::{
    CONSENT_MIGRATION_SQL, ConsentChange, ConsentDecision, ConsentRecord, ConsentSource,
    ConsentStore, InMemoryConsentStore, PolicyVersion, PostgresConsentStore, Purpose,
};
use baukit_erasure::with_system_writes;
use baukit_test::{DifferentialConfig, DifferentialRng, DifferentialSubject, assert_differential};
use jiff::{SignedDuration, Timestamp};
use sqlx::PgPool;

const ACCOUNTS: [&str; 2] = ["account-0", "account-1"];
const PURPOSES: [&str; 2] = ["analytics", "marketing"];
const VERSIONS: [&str; 2] = ["2026-11", "2026-12"];
const START_SECOND: i64 = 1_800_000_000;
const NANOS: [i32; 3] = [0, 500, 999_999_999];
const MAX_CHANGES: u64 = 3;

#[derive(Clone, Debug)]
struct Change {
    purpose: usize,
    granted: bool,
    version: usize,
}

#[derive(Clone, Debug)]
enum Command {
    Record {
        account: usize,
        changes: Vec<Change>,
        at: Timestamp,
    },
    History(usize),
}

#[derive(Debug, PartialEq)]
enum Observed {
    Appended(usize),
    History(Vec<ConsentRecord>),
    Failed,
}

fn generate(rng: &mut DifferentialRng) -> Command {
    let account = rng.index(ACCOUNTS.len());
    if rng.chance(1, 3) {
        return Command::History(account);
    }
    let count = rng.below(MAX_CHANGES) + 1;
    let changes = (0..count)
        .map(|_| Change {
            purpose: rng.index(PURPOSES.len()),
            granted: rng.chance(1, 2),
            version: rng.index(VERSIONS.len()),
        })
        .collect();
    let second = START_SECOND + i64::try_from(rng.below(10)).unwrap_or(0);
    let at = Timestamp::UNIX_EPOCH + SignedDuration::new(second, NANOS[rng.index(NANOS.len())]);
    Command::Record {
        account,
        changes,
        at,
    }
}

fn consent_change(change: &Change) -> Option<ConsentChange> {
    Some(ConsentChange {
        purpose: Purpose::new(PURPOSES.get(change.purpose)?).ok()?,
        decision: if change.granted {
            ConsentDecision::Granted
        } else {
            ConsentDecision::Withdrawn
        },
        policy_version: PolicyVersion::new(VERSIONS.get(change.version)?).ok()?,
        source: ConsentSource::User,
    })
}

struct Subject<S>(S);

impl<S: ConsentStore> DifferentialSubject<Command> for Subject<S> {
    type Output = Observed;

    async fn apply(&mut self, command: &Command) -> Observed {
        match command {
            Command::Record {
                account,
                changes,
                at,
            } => {
                let Some(changes) = changes
                    .iter()
                    .map(consent_change)
                    .collect::<Option<Vec<_>>>()
                else {
                    return Observed::Failed;
                };
                let recorded = self.0.record(ACCOUNTS[*account], &changes, *at);
                match with_system_writes(recorded).await {
                    Ok(appended) => Observed::Appended(appended),
                    Err(_) => Observed::Failed,
                }
            }
            Command::History(account) => match self.0.history(ACCOUNTS[*account]).await {
                Ok(records) => Observed::History(records),
                Err(_) => Observed::Failed,
            },
        }
    }
}

async fn emptied(pool: &PgPool) -> Result<Subject<PostgresConsentStore>, sqlx::Error> {
    sqlx::query("DELETE FROM consent_records")
        .execute(pool)
        .await?;
    Ok(Subject(PostgresConsentStore::new(pool.clone())))
}

#[tokio::test]
#[ignore = "requires Docker"]
async fn memory_store_matches_postgres_on_generated_streams()
-> Result<(), Box<dyn std::error::Error>> {
    let container = baukit_test::start_postgres().await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    sqlx::raw_sql(CONSENT_MIGRATION_SQL).execute(&pool).await?;
    assert_differential(
        DifferentialConfig::default(),
        || generate,
        async || emptied(&pool).await,
        async || Ok(Subject(InMemoryConsentStore::default())),
    )
    .await;
    Ok(())
}
