#![cfg(test)]
//! The daily spending limit of API tokens and OAuth clients.

use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU32,
};

use baukit_auth::{
    access::Permission,
    client_grant::{RecheckError, reserve_spend},
    credential_usage::{
        CredentialLimits, GrantLimitReached, Spend, SpendHold, erase_owner_credential_usage,
        erase_owner_spend_holds, purge_spend_holds, return_spend, usage_day,
    },
    erase_owner_api_tokens, purges,
};
use baukit_test::{
    DifferentialConfig, DifferentialRng, DifferentialSubject, InMemoryCredentialUsage,
    SpendRefusal, assert_differential,
};
use jiff::{SignedDuration, Timestamp};
use jiff_sqlx::ToSqlx as _;
use proptest::prelude::*;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::{
    credential_recheck::{
        FixedClock, NOTES_READ, NOTES_WRITE, PATIENCE, TestError, fixture, instant, owner,
        token_caller, wait_for_blocked_update,
    },
    credential_usage::{CREDENTIALS, Database, HOURS, at, credential_id, owner_id, via},
};

const OPERATIONS: u64 = 6;
const MAX_UNITS: u32 = 4;
const MAX_LIMIT: u32 = 6;

/// One transaction that reserves or returns a spend, `at_h` hours after a midnight in UTC.
#[derive(Clone, Copy, Debug)]
struct Step {
    returns: bool,
    operation: u64,
    credential: u64,
    units: u32,
    /// 0 is no limit.
    limit: u32,
    at_h: u64,
    commits: bool,
}

#[derive(Debug, Eq, PartialEq)]
enum Answer {
    Reserved(Result<SpendHold, SpendRefusal>),
    Returned(bool),
}

/// The answer, and the units of the credential on the day of the step afterwards.
type Observed = (Answer, u64);

impl Step {
    fn spend(self) -> Spend {
        Spend {
            operation_id: Uuid::from_u128(u128::from(self.operation) + 1),
            units: self.units,
        }
    }

    fn credential_id(self) -> Uuid {
        credential_id(0, self.credential)
    }
}

fn generate(rng: &mut DifferentialRng) -> Step {
    let small = |value: u64| u32::try_from(value).unwrap_or(0);
    Step {
        returns: rng.below(3) == 0,
        operation: rng.below(OPERATIONS),
        credential: rng.below(CREDENTIALS),
        units: 1 + small(rng.below(u64::from(MAX_UNITS))),
        limit: small(rng.below(u64::from(MAX_LIMIT) + 1)),
        at_h: rng.below(HOURS),
        commits: rng.below(4) > 0,
    }
}

fn apply_in_memory(usage: &mut InMemoryCredentialUsage, step: Step) -> Observed {
    let owner = owner_id(0);
    let mut transaction = usage.clone();
    let answer = if step.returns {
        Answer::Returned(transaction.return_spend(owner, step.spend().operation_id))
    } else {
        let limits = CredentialLimits {
            write_limit_per_day: None,
            spend_limit_per_day: NonZeroU32::new(step.limit),
        };
        let now = at(step.at_h);
        Answer::Reserved(transaction.reserve_spend(
            owner,
            step.credential_id(),
            step.spend(),
            limits,
            now,
        ))
    };
    if step.commits {
        *usage = transaction;
    }
    let spent = usage.spent(owner, step.credential_id(), at(step.at_h));
    (answer, spent)
}

impl DifferentialSubject<Step> for InMemoryCredentialUsage {
    type Output = Observed;

    async fn apply(&mut self, step: &Step) -> Observed {
        apply_in_memory(self, *step)
    }
}

impl Database {
    async fn step(&self, step: Step) -> Result<Observed, TestError> {
        let (owner, id) = (owner_id(0), step.credential_id());
        limit_spend(&self.0, id, NonZeroU32::new(step.limit)).await?;
        let clock = FixedClock(at(step.at_h));
        let mut transaction = self.0.begin().await?;
        let answer = if step.returns {
            let operation_id = step.spend().operation_id;
            Answer::Returned(return_spend(&mut *transaction, owner, operation_id, &clock).await?)
        } else {
            let needed = [NOTES_WRITE];
            let via = via(id, step.credential);
            let reserved =
                reserve_spend(&mut transaction, owner, via, &needed, step.spend(), &clock).await;
            Answer::Reserved(match reserved {
                Ok(hold) => Ok(hold),
                Err(RecheckError::LimitReached(denial)) => Err(SpendRefusal::LimitReached(denial)),
                Err(RecheckError::OperationReused) => Err(SpendRefusal::OperationReused),
                Err(other) => return Err(other.into()),
            })
        };
        if step.commits && !matches!(answer, Answer::Reserved(Err(_))) {
            transaction.commit().await?;
        } else {
            transaction.rollback().await?;
        }
        let mut connection = self.0.acquire().await?;
        let spent = spent_on(&mut connection, owner, id, clock.0).await?;
        Ok((answer, spent))
    }
}

impl DifferentialSubject<Step> for Database {
    type Output = Observed;

    async fn apply(&mut self, step: &Step) -> Observed {
        self.step(*step).await.expect("database")
    }
}

async fn limit_spend(
    pool: &PgPool,
    credential_id: Uuid,
    limit: Option<NonZeroU32>,
) -> Result<(), sqlx::Error> {
    for update in [
        "UPDATE api_tokens SET spend_limit_per_day = $2 WHERE id = $1",
        "UPDATE client_grants SET spend_limit_per_day = $2 WHERE id = $1",
    ] {
        sqlx::query(update)
            .bind(credential_id)
            .bind(limit.map(|limit| i64::from(limit.get())))
            .execute(pool)
            .await?;
    }
    Ok(())
}

async fn spent_on(
    connection: &mut PgConnection,
    owner_id: Uuid,
    credential_id: Uuid,
    now: Timestamp,
) -> Result<u64, TestError> {
    let spent: Option<i64> = sqlx::query_scalar(
        "SELECT spent FROM credential_usage
         WHERE owner_id = $1 AND credential_id = $2 AND day = $3",
    )
    .bind(owner_id)
    .bind(credential_id)
    .bind(usage_day(now).to_sqlx())
    .fetch_optional(connection)
    .await?;
    Ok(u64::try_from(spent.unwrap_or(0))?)
}

async fn rows(connection: &mut PgConnection, owner_id: Uuid) -> Result<(i64, i64), sqlx::Error> {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM credential_usage WHERE owner_id = $1),
                (SELECT count(*) FROM spend_holds WHERE owner_id = $1)",
    )
    .bind(owner_id)
    .fetch_one(connection)
    .await
}

fn spend(units: u32) -> Spend {
    Spend {
        operation_id: Uuid::now_v7(),
        units,
    }
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let step = (
        prop::bool::weighted(0.3),
        0..OPERATIONS,
        0..CREDENTIALS,
        1..=MAX_UNITS,
        0..=MAX_LIMIT,
        0..HOURS,
        prop::bool::weighted(0.8),
    )
        .prop_map(
            |(returns, operation, credential, units, limit, at_h, commits)| Step {
                returns,
                operation,
                credential,
                units,
                limit,
                at_h,
                commits,
            },
        );
    prop::collection::vec(step, 0..80)
}

#[derive(Clone, Copy)]
struct Hold {
    credential: u64,
    day: u64,
    units: u32,
    returned: bool,
}

proptest! {
    /// P-56: a spend passes exactly when the sum of the committed spends of its credential and day
    /// that were not returned leaves room for it. A rollback counts nothing, a repeated operation
    /// counts once, and a return takes its units off the day on which they were counted, once.
    /// Guards: baukit_auth::credential_usage::spend::spend_fits
    /// Mutant: crates/baukit-auth/src/credential_usage/spend.rs: `spent <= u64::from(room)` -> `spent < u64::from(room)`
    #[test]
    fn a_spend_passes_while_the_sum_of_its_day_leaves_room(steps in steps()) {
        let mut usage = InMemoryCredentialUsage::new();
        let mut holds: BTreeMap<u64, Hold> = BTreeMap::new();
        for step in steps {
            let day = step.at_h / 24;
            let sum = |holds: &BTreeMap<u64, Hold>| -> u64 {
                holds
                    .values()
                    .filter(|hold| !hold.returned && (hold.credential, hold.day) == (step.credential, day))
                    .map(|hold| u64::from(hold.units))
                    .sum()
            };
            let has_room =
                step.limit == 0 || sum(&holds) + u64::from(step.units) <= u64::from(step.limit);
            let stored = holds.get(&step.operation).copied();
            let expected = match stored {
                _ if step.returns => Answer::Returned(stored.is_some_and(|hold| !hold.returned)),
                Some(hold)
                    if !hold.returned
                        && (hold.credential, hold.units) == (step.credential, step.units) =>
                {
                    Answer::Reserved(Ok(SpendHold::Repeated))
                }
                Some(_) => Answer::Reserved(Err(SpendRefusal::OperationReused)),
                None if has_room => Answer::Reserved(Ok(SpendHold::Counted)),
                None => {
                    let limit = NonZeroU32::new(step.limit).unwrap_or(NonZeroU32::MIN);
                    let refusal = GrantLimitReached::for_spend(limit, at(step.at_h));
                    Answer::Reserved(Err(SpendRefusal::LimitReached(refusal)))
                }
            };
            let (answer, spent) = apply_in_memory(&mut usage, step);
            prop_assert_eq!(&answer, &expected);
            match answer {
                Answer::Reserved(Ok(SpendHold::Counted)) if step.commits => {
                    let hold = Hold {
                        credential: step.credential,
                        day,
                        units: step.units,
                        returned: false,
                    };
                    holds.insert(step.operation, hold);
                }
                Answer::Returned(true) if step.commits => {
                    holds.entry(step.operation).and_modify(|hold| hold.returned = true);
                }
                _ => {}
            }
            prop_assert_eq!(spent, sum(&holds));
        }
    }
}

#[tokio::test]
async fn generated_streams_reach_every_answer() {
    let mut rng = DifferentialRng::new(1);
    let mut outcomes = BTreeSet::new();
    let config = DifferentialConfig::default();
    for _ in 0..config.seeds {
        let mut usage = InMemoryCredentialUsage::new();
        for _ in 0..config.steps {
            let step = generate(&mut rng);
            outcomes.insert(match usage.apply(&step).await.0 {
                Answer::Reserved(Ok(SpendHold::Counted)) if step.commits => "counted",
                Answer::Reserved(Ok(SpendHold::Repeated)) => "repeated",
                Answer::Reserved(Err(SpendRefusal::LimitReached(_))) => "refused",
                Answer::Reserved(Err(SpendRefusal::OperationReused)) => "reused",
                Answer::Returned(true) => "returned",
                Answer::Returned(false) => "nothing to return",
                Answer::Reserved(Ok(_)) => "rolled back",
            });
        }
    }
    let all = [
        "counted",
        "nothing to return",
        "refused",
        "repeated",
        "returned",
        "reused",
        "rolled back",
    ];
    assert_eq!(outcomes, BTreeSet::from(all));
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn postgres_holds_spends_like_the_fake_on_generated_streams() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    assert_differential(
        DifferentialConfig::default(),
        || generate,
        async || {
            Database::emptied(&pool)
                .await
                .map_err(|error| error.to_string())
        },
        async || Ok(InMemoryCredentialUsage::new()),
    )
    .await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_first_spend_above_the_limit_is_refused_and_leaves_no_row() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let owner_id = owner(&pool).await?;
    let (token, token_id, _) = token_caller(&pool, owner_id).await?;
    limit_spend(&pool, token_id, NonZeroU32::new(5)).await?;
    let clock = FixedClock(instant());
    let needed = [NOTES_WRITE];

    let mut transaction = pool.begin().await?;
    for units in [6, u32::MAX] {
        let refused = token
            .reserve_spend(&mut transaction, owner_id, &needed, spend(units), &clock)
            .await;
        assert!(matches!(refused, Err(RecheckError::LimitReached(_))));
        assert_eq!(rows(&mut transaction, owner_id).await?, (0, 0));
    }
    let hold = token
        .reserve_spend(&mut transaction, owner_id, &needed, spend(5), &clock)
        .await?;
    assert_eq!(hold, SpendHold::Counted);
    assert_eq!(rows(&mut transaction, owner_id).await?, (1, 1));
    let free = token
        .reserve_spend(&mut transaction, owner_id, &needed, spend(0), &clock)
        .await?;
    assert_eq!(free, SpendHold::Uncounted);
    let spent = spent_on(&mut transaction, owner_id, token_id, instant()).await?;
    assert_eq!(spent, 5);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_spend_needs_an_active_credential_with_the_permission() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let owner_id = owner(&pool).await?;
    let (token, token_id, _) = token_caller(&pool, owner_id).await?;
    let mut connection = pool.acquire().await?;
    let clock = FixedClock(instant());
    let missing = [NOTES_WRITE, Permission::new("credits:spend")];
    let refused = token
        .reserve_spend(&mut connection, owner_id, &missing, spend(1), &clock)
        .await;
    assert!(matches!(refused, Err(RecheckError::PermissionDenied)));
    let refused = token
        .reserve_spend(&mut connection, owner_id, &[NOTES_READ], spend(1), &clock)
        .await;
    assert!(matches!(refused, Err(RecheckError::PermissionDenied)));

    sqlx::query("UPDATE api_tokens SET revoked_at = now() WHERE id = $1")
        .bind(token_id)
        .execute(&pool)
        .await?;
    let refused = token
        .reserve_spend(&mut connection, owner_id, &[NOTES_WRITE], spend(1), &clock)
        .await;
    assert!(matches!(refused, Err(RecheckError::InactiveToken)));
    assert_eq!(rows(&mut connection, owner_id).await?, (0, 0));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn of_two_parallel_spends_with_room_for_one_only_one_commits() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    for (first_commits, same_operation) in [(true, false), (false, false), (true, true)] {
        let owner_id = owner(&pool).await?;
        let (token, token_id, _) = token_caller(&pool, owner_id).await?;
        limit_spend(&pool, token_id, NonZeroU32::new(5)).await?;
        let clock = FixedClock(instant());
        let one = spend(3);
        let other = if same_operation { one } else { spend(3) };

        let mut first = pool.begin().await?;
        token
            .reserve_spend(&mut first, owner_id, &[NOTES_WRITE], one, &clock)
            .await?;
        let second = {
            let (pool, token) = (pool.clone(), token.clone());
            tokio::spawn(async move {
                let mut second = pool.begin().await?;
                let hold = token
                    .reserve_spend(&mut second, owner_id, &[NOTES_WRITE], other, &clock)
                    .await?;
                second.commit().await?;
                Ok::<_, RecheckError>(hold)
            })
        };
        wait_for_blocked_update(&pool).await?;
        if first_commits {
            first.commit().await?;
        } else {
            first.rollback().await?;
        }
        let second = tokio::time::timeout(PATIENCE, second).await??;
        match (first_commits, same_operation) {
            (true, false) => assert!(matches!(second, Err(RecheckError::LimitReached(_)))),
            (true, true) => assert_eq!(second?, SpendHold::Repeated),
            (false, _) => assert_eq!(second?, SpendHold::Counted),
        }
        let mut connection = pool.acquire().await?;
        let spent = spent_on(&mut connection, owner_id, token_id, instant()).await?;
        assert_eq!(spent, 3);
        assert_eq!(rows(&mut connection, owner_id).await?, (1, 1));
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn of_two_parallel_returns_one_gives_the_units_back_to_their_day() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let owner_id = owner(&pool).await?;
    let (token, token_id, _) = token_caller(&pool, owner_id).await?;
    let (one, kept) = (spend(3), spend(2));
    let mut connection = pool.acquire().await?;
    for spend in [one, kept] {
        token
            .reserve_spend(
                &mut connection,
                owner_id,
                &[NOTES_WRITE],
                spend,
                &FixedClock(instant()),
            )
            .await?;
    }
    let tomorrow = FixedClock(instant() + SignedDuration::from_hours(24));
    let stranger = return_spend(&pool, Uuid::now_v7(), one.operation_id, &tomorrow).await?;
    assert!(!stranger);

    let mut first = pool.begin().await?;
    assert!(return_spend(&mut *first, owner_id, one.operation_id, &tomorrow).await?);
    let second = {
        let pool = pool.clone();
        tokio::spawn(
            async move { return_spend(&pool, owner_id, one.operation_id, &tomorrow).await },
        )
    };
    wait_for_blocked_update(&pool).await?;
    first.commit().await?;
    assert!(!tokio::time::timeout(PATIENCE, second).await???);
    let spent = spent_on(&mut connection, owner_id, token_id, instant()).await?;
    assert_eq!(spent, 2);
    let reused = token
        .reserve_spend(&mut connection, owner_id, &[NOTES_WRITE], one, &tomorrow)
        .await;
    assert!(matches!(reused, Err(RecheckError::OperationReused)));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erasure_waits_for_a_spend_and_leaves_no_hold() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let owner_id = owner(&pool).await?;
    let (token, _, _) = token_caller(&pool, owner_id).await?;
    let mut write = pool.begin().await?;
    let clock = FixedClock(instant());
    token
        .reserve_spend(&mut write, owner_id, &[NOTES_WRITE], spend(1), &clock)
        .await?;
    let erasing = {
        let pool = pool.clone();
        tokio::spawn(async move {
            let mut erasure = pool.begin().await?;
            erase_owner_api_tokens(&mut *erasure, owner_id).await?;
            let holds = erase_owner_spend_holds(&mut *erasure, owner_id).await?;
            let counts = erase_owner_credential_usage(&mut *erasure, owner_id).await?;
            sqlx::query("DELETE FROM owners WHERE id = $1")
                .bind(owner_id)
                .execute(&mut *erasure)
                .await?;
            erasure.commit().await?;
            Ok::<_, sqlx::Error>((holds, counts))
        })
    };
    wait_for_blocked_update(&pool).await?;
    write.commit().await?;
    let erased = tokio::time::timeout(PATIENCE, erasing).await???;
    assert_eq!(erased, (1, 1));
    let mut connection = pool.acquire().await?;
    assert_eq!(rows(&mut connection, owner_id).await?, (0, 0));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_daily_purge_deletes_holds_of_days_more_than_30_days_ago() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let owner_id = owner(&pool).await?;
    let (token, _, _) = token_caller(&pool, owner_id).await?;
    let mut connection = pool.acquire().await?;
    let day = |days: i64| instant() - SignedDuration::from_hours(24 * days);
    for days in [0, 30, 31, 32] {
        let clock = FixedClock(day(days));
        token
            .reserve_spend(&mut connection, owner_id, &[NOTES_WRITE], spend(1), &clock)
            .await?;
    }
    let first = purge_spend_holds(&pool, day(30), NonZeroU32::MIN).await?;
    assert_eq!(first, 1);
    let purges = purges(&pool);
    let purge = purges
        .as_slice()
        .iter()
        .find(|purge| purge.table() == "spend_holds")
        .ok_or("the purge is in the daily run")?;
    assert_eq!(purge.batch(instant()).await?.deleted, 1);
    assert_eq!(rows(&mut connection, owner_id).await?.1, 2);
    Ok(())
}
