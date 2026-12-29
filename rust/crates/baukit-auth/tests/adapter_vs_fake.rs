#![cfg(test)]
//! Holds `InMemoryApiTokenStore` equal to `PostgresApiTokenStore` on generated command streams.

use std::{collections::BTreeSet, error::Error, num::NonZeroU32};

use baukit_auth::{
    ApiToken, ApiTokenPolicyRejection, ApiTokenRecord, ApiTokenStore, ApiTokenStoreError,
    PostgresApiTokenStore, access::ChosenObjects,
};
use baukit_test::{
    DifferentialConfig, DifferentialRng, DifferentialSubject, InMemoryApiTokenStore,
    PostgresTestContainer, assert_differential,
};
use jiff::{SignedDuration, Timestamp};
use sqlx::PgPool;
use uuid::Uuid;

use crate::merged::migrations;

type TestError = Box<dyn Error + Send + Sync>;

const OWNERS: u64 = 2;
const TOKEN_SLOTS: u64 = 6;
const HASH_SLOTS: u8 = 6;
const MAX_OFFSET_S: u64 = 6;
const MAX_LIFETIME_S: u64 = 3;
const ACTIVE_LIMIT: NonZeroU32 = NonZeroU32::new(3).expect("three is not zero");

#[derive(Clone, Debug)]
enum Command {
    Create {
        owner: u64,
        token: u64,
        hash: u8,
        at_s: u64,
        lifetime_s: u64,
    },
    Find {
        hash: u8,
    },
    Touch {
        token: u64,
        at_s: u64,
    },
    Revoke {
        owner: u64,
        token: u64,
        at_s: u64,
    },
    List {
        owner: u64,
        at_s: u64,
    },
}

fn generate(rng: &mut DifferentialRng) -> Command {
    let owner = rng.below(OWNERS);
    let token = rng.below(TOKEN_SLOTS);
    let at_s = rng.below(MAX_OFFSET_S);
    match rng.below(6) {
        0 | 1 => Command::Create {
            owner,
            token,
            hash: hash_slot(rng),
            at_s,
            lifetime_s: 1 + rng.below(MAX_LIFETIME_S),
        },
        2 => Command::Find {
            hash: hash_slot(rng),
        },
        3 => Command::Touch { token, at_s },
        4 => Command::Revoke { owner, token, at_s },
        _ => Command::List { owner, at_s },
    }
}

fn hash_slot(rng: &mut DifferentialRng) -> u8 {
    u8::try_from(rng.below(u64::from(HASH_SLOTS))).unwrap_or(0)
}

fn id(slot: u64) -> Uuid {
    Uuid::from_u128(u128::from(slot) + 1)
}

fn resources(token: u64) -> ChosenObjects {
    let ids = (0..token).map(|slot| Uuid::from_u128(u128::from(slot)));
    let by_type = (token > 0).then(|| ("notebook".to_owned(), ids.collect()));
    ChosenObjects::new(by_type.into_iter().collect()).expect("chosen objects")
}

fn owner_id(slot: u64) -> Uuid {
    Uuid::from_u128((u128::from(slot) + 1) << 64)
}

fn instant(offset_s: u64) -> Timestamp {
    let base = jiff::tz::TimeZone::UTC
        .to_timestamp(jiff::civil::datetime(2026, 9, 27, 12, 0, 0, 0))
        .expect("valid test instant");
    base + SignedDuration::from_secs(i64::try_from(offset_s).unwrap_or(0))
}

fn rejection() -> ApiTokenPolicyRejection {
    ApiTokenPolicyRejection::new("api_tokens_active_limit").expect("valid code")
}

/// What a caller observes. An internal failure compares by kind, since its diagnostic is
/// private to each adapter.
#[derive(Debug, PartialEq, Eq)]
enum Observed {
    Token(ApiToken),
    Found(Option<ApiToken>),
    Done,
    Revoked(bool),
    Listed(Vec<ApiToken>),
    Internal,
    Rejected(ApiTokenPolicyRejection),
}

struct Driver<S>(S);

impl<S: ApiTokenStore> DifferentialSubject<Command> for Driver<S> {
    type Output = Observed;

    async fn apply(&mut self, command: &Command) -> Observed {
        let result = match *command {
            Command::Create {
                owner,
                token,
                hash,
                at_s,
                lifetime_s,
            } => self
                .0
                .create(ApiTokenRecord {
                    id: id(token),
                    owner_id: owner_id(owner),
                    name: format!("token {token}"),
                    secret_hash: vec![hash; 32],
                    display_prefix: "bk_test".to_owned(),
                    grants: BTreeSet::from(["records:read".to_owned()]),
                    ask_first: ["records:read".to_owned()]
                        .into_iter()
                        .filter(|_| token % 2 == 0)
                        .collect(),
                    write_limit_per_day: u32::try_from(token).ok().and_then(NonZeroU32::new),
                    spend_limit_per_day: NonZeroU32::new(30),
                    resources: resources(token),
                    created_at: instant(at_s),
                    expires_at: instant(at_s + lifetime_s),
                })
                .await
                .map(Observed::Token),
            Command::Find { hash } => self
                .0
                .find_by_hash(&[hash; 32])
                .await
                .map(|found| Observed::Found(found.map(|stored| stored.token))),
            Command::Touch { token, at_s } => self
                .0
                .touch_last_used(id(token), instant(at_s))
                .await
                .map(|()| Observed::Done),
            Command::Revoke { owner, token, at_s } => self
                .0
                .revoke(owner_id(owner), id(token), instant(at_s))
                .await
                .map(Observed::Revoked),
            Command::List { owner, at_s } => self
                .0
                .list_for_owner(owner_id(owner), instant(at_s))
                .await
                .map(Observed::Listed),
        };
        result.unwrap_or_else(|error| match error {
            ApiTokenStoreError::Internal(_) => Observed::Internal,
            ApiTokenStoreError::PolicyRejected(rejection) => Observed::Rejected(rejection),
        })
    }
}

async fn postgres() -> Result<(PostgresTestContainer, PgPool), TestError> {
    let migrations = migrations()?;
    let fixture = baukit_test::start_postgres_with_migrations(migrations.path()).await?;
    let pool = PgPool::connect(fixture.connection_url()).await?;
    Ok((fixture, pool))
}

async fn emptied(pool: &PgPool) -> Result<Driver<PostgresApiTokenStore>, String> {
    sqlx::query("TRUNCATE api_tokens")
        .execute(pool)
        .await
        .map_err(|error| error.to_string())?;
    Ok(Driver(
        PostgresApiTokenStore::new(pool.clone()).with_active_token_limit(ACTIVE_LIMIT, rejection()),
    ))
}

async fn memory() -> Result<Driver<InMemoryApiTokenStore>, String> {
    Ok(Driver(
        InMemoryApiTokenStore::new().with_active_token_limit(ACTIVE_LIMIT, rejection()),
    ))
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn memory_store_matches_postgres_on_generated_streams() -> Result<(), TestError> {
    let (_fixture, pool) = postgres().await?;
    assert_differential(
        DifferentialConfig::default(),
        || generate,
        async || emptied(&pool).await,
        memory,
    )
    .await;
    Ok(())
}

#[tokio::test]
async fn generated_streams_reach_every_outcome() {
    let mut rng = DifferentialRng::new(1);
    let mut outcomes = BTreeSet::new();
    for _ in 0..20 {
        let mut driver = memory().await.expect("driver");
        for _ in 0..DifferentialConfig::default().steps {
            let observed = driver.apply(&generate(&mut rng)).await;
            let kind = match observed {
                Observed::Token(_) => "token",
                Observed::Found(Some(_)) => "found",
                Observed::Revoked(true) => "revoked",
                Observed::Listed(tokens) if tokens.len() > 1 => "listed several",
                Observed::Internal => "internal",
                Observed::Rejected(_) => "rejected",
                Observed::Found(None) | Observed::Done | Observed::Revoked(false) => "other",
                Observed::Listed(_) => "listed",
            };
            outcomes.insert(kind);
        }
    }
    for kind in [
        "token",
        "found",
        "revoked",
        "listed several",
        "internal",
        "rejected",
    ] {
        assert!(outcomes.contains(kind), "no stream reached {kind}");
    }
}
