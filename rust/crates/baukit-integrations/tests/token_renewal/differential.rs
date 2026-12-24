//! Holds `InMemoryRenewalStore` equal to `PostgresRenewalStore` on generated command streams.

use std::time::Duration;

use baukit_integrations::token_renewal::{
    ClaimOutcome, InMemoryRenewalStore, RenewalClaim, RenewalEnd, RenewalRequest, RenewalStore,
    TokensDigest,
    postgres::{PostgresRenewalStore, TOKEN_RENEWALS_MIGRATION_SQL},
};
use baukit_test::{DifferentialConfig, DifferentialRng, DifferentialSubject, assert_differential};
use sqlx::PgPool;
use uuid::Uuid;

const OVER: Duration = Duration::ZERO;
const LONG: Duration = Duration::from_secs(1000);

#[derive(Clone, Debug)]
enum Command {
    Claim(RenewalClaim, Duration),
    Record(RenewalClaim, RenewalRequest),
    End(RenewalClaim, RenewalEnd),
    Forget(RenewalClaim),
}

#[derive(Debug, PartialEq)]
enum Observed {
    Busy,
    Claimed(Option<(TokensDigest, u32, bool, bool)>),
    Recorded(bool),
    Done,
    Failed(String),
}

fn time(rng: &mut DifferentialRng) -> Duration {
    [OVER, LONG][rng.index(2)]
}

fn generate(rng: &mut DifferentialRng) -> Command {
    let claim = RenewalClaim {
        owner_id: Uuid::from_u128(u128::from(rng.below(2))),
        scope_id: Uuid::from_u128(0),
        claim_id: Uuid::from_u128(u128::from(rng.below(3))),
    };
    match rng.below(10) {
        0..=3 => Command::Claim(claim, time(rng)),
        4..=6 => {
            let request = RenewalRequest {
                tokens: TokensDigest([u8::from(rng.below(2) == 0); 32]),
                attempt: 1 + u32::try_from(rng.below(3)).unwrap_or(0),
                pause: time(rng),
                lease: time(rng),
            };
            Command::Record(claim, request)
        }
        7 | 8 => {
            let ends = [
                RenewalEnd::Forget,
                RenewalEnd::Refused,
                RenewalEnd::Wait(time(rng)),
            ];
            Command::End(claim, ends[rng.index(ends.len())])
        }
        _ => Command::Forget(claim),
    }
}

struct Subject<S>(S);

impl<S: RenewalStore> DifferentialSubject<Command> for Subject<S> {
    type Output = Observed;

    async fn apply(&mut self, command: &Command) -> Observed {
        let result = match command {
            Command::Claim(claim, lease) => {
                self.0
                    .claim(claim, *lease)
                    .await
                    .map(|outcome| match outcome {
                        ClaimOutcome::Claimed(earlier) => {
                            Observed::Claimed(earlier.map(|earlier| {
                                let waits = !earlier.wait.is_zero();
                                (earlier.tokens, earlier.attempts, waits, earlier.refused)
                            }))
                        }
                        ClaimOutcome::Busy | ClaimOutcome::OwnerGone => Observed::Busy,
                    })
            }
            Command::Record(claim, request) => self
                .0
                .record_request(claim, request)
                .await
                .map(Observed::Recorded),
            Command::End(claim, end) => self.0.end(claim, *end).await.map(|()| Observed::Done),
            Command::Forget(claim) => self
                .0
                .forget(claim.owner_id, claim.scope_id)
                .await
                .map(|()| Observed::Done),
        };
        result.unwrap_or_else(|error| Observed::Failed(error.to_string()))
    }
}

async fn emptied(pool: &PgPool) -> Result<Subject<PostgresRenewalStore>, sqlx::Error> {
    sqlx::query("TRUNCATE baukit_token_renewals")
        .execute(pool)
        .await?;
    Ok(Subject(PostgresRenewalStore::new(pool.clone())))
}

#[tokio::test]
#[ignore = "requires Docker"]
async fn memory_store_matches_postgres_on_generated_streams()
-> Result<(), Box<dyn std::error::Error>> {
    let container = baukit_test::start_postgres().await?;
    let pool = PgPool::connect(container.connection_url()).await?;
    sqlx::raw_sql(TOKEN_RENEWALS_MIGRATION_SQL)
        .execute(&pool)
        .await?;
    assert_differential(
        DifferentialConfig::default(),
        || generate,
        async || emptied(&pool).await,
        async || Ok(Subject(InMemoryRenewalStore::default())),
    )
    .await;
    Ok(())
}
