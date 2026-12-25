#![cfg(test)]
//! Holds `InMemoryOAuthStateStore` equal to `PostgresOAuthStateStore` on generated command streams.

use baukit_integrations::oauth_state::{
    ConsumeOutcome, InMemoryOAuthStateStore, OAuthStateStore, PendingOAuthFlow, PkceVerifier,
    TokenHash,
    postgres::{OAUTH_STATE_MIGRATION_SQL, PostgresOAuthStateStore},
};
use baukit_test::{DifferentialConfig, DifferentialRng, DifferentialSubject, assert_differential};
use jiff::{SignedDuration, Timestamp};
use sqlx::PgPool;

const HASHES: u8 = 4;
const START_SECOND: i64 = 1_800_000_000;
const SECONDS: u64 = 4;
const NANOS: [i32; 3] = [0, 500, 999_999_999];

#[derive(Clone, Debug)]
enum Command {
    Insert { hash: u8, expires_at: Timestamp },
    Consume(u8),
    Purge(Timestamp),
}

#[derive(Debug, PartialEq)]
enum Observed {
    Inserted,
    Refused,
    Consumed { user: String, expires_at: Timestamp },
    AlreadyUsed,
    Unknown,
    Purged(u64),
    Failed,
}

fn moment(rng: &mut DifferentialRng) -> Timestamp {
    let second = START_SECOND + i64::try_from(rng.below(SECONDS)).unwrap_or(0);
    let nanos = NANOS[rng.index(NANOS.len())];
    Timestamp::UNIX_EPOCH + SignedDuration::new(second, nanos)
}

fn generate(rng: &mut DifferentialRng) -> Command {
    let hash = u8::try_from(rng.below(u64::from(HASHES))).unwrap_or(0);
    match rng.below(5) {
        0 | 1 => Command::Insert {
            hash,
            expires_at: moment(rng),
        },
        2 | 3 => Command::Consume(hash),
        _ => Command::Purge(moment(rng)),
    }
}

struct Subject<S>(S);

impl<S: OAuthStateStore> DifferentialSubject<Command> for Subject<S> {
    type Output = Observed;

    async fn apply(&mut self, command: &Command) -> Observed {
        match command {
            Command::Insert { hash, expires_at } => {
                let flow = PendingOAuthFlow {
                    state_hash: TokenHash([*hash; 32]),
                    binding_hash: TokenHash([0xb0; 32]),
                    user: format!("user-{hash}"),
                    provider: "github".into(),
                    redirect: "/linked".into(),
                    pkce_verifier: Some(PkceVerifier::from_stored("verifier".into())),
                    expires_at: *expires_at,
                };
                match self.0.insert(flow).await {
                    Ok(()) => Observed::Inserted,
                    Err(_) => Observed::Refused,
                }
            }
            Command::Consume(hash) => match self.0.consume(&TokenHash([*hash; 32])).await {
                Ok(ConsumeOutcome::Consumed(flow)) => Observed::Consumed {
                    user: flow.user,
                    expires_at: flow.expires_at,
                },
                Ok(ConsumeOutcome::AlreadyUsed) => Observed::AlreadyUsed,
                Ok(ConsumeOutcome::Unknown) => Observed::Unknown,
                Err(_) => Observed::Failed,
            },
            Command::Purge(now) => match self.0.purge_expired(*now).await {
                Ok(count) => Observed::Purged(count),
                Err(_) => Observed::Failed,
            },
        }
    }
}

async fn emptied(pool: &PgPool) -> Result<Subject<PostgresOAuthStateStore>, sqlx::Error> {
    sqlx::query("TRUNCATE oauth_states, oauth_states_used")
        .execute(pool)
        .await?;
    Ok(Subject(PostgresOAuthStateStore::new(pool.clone())))
}

#[tokio::test]
#[ignore = "requires Docker"]
async fn memory_store_matches_postgres_on_generated_streams()
-> Result<(), Box<dyn std::error::Error>> {
    let container = baukit_test::start_postgres().await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    sqlx::raw_sql(OAUTH_STATE_MIGRATION_SQL)
        .execute(&pool)
        .await?;
    assert_differential(
        DifferentialConfig::default(),
        || generate,
        async || emptied(&pool).await,
        async || Ok(Subject(InMemoryOAuthStateStore::default())),
    )
    .await;
    Ok(())
}
