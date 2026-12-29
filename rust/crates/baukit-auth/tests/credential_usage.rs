#![cfg(test)]
//! The daily write limit of API tokens and OAuth clients.

use std::{collections::BTreeSet, num::NonZeroU32};

use axum::{body::to_bytes, http::StatusCode, response::IntoResponse as _};
use baukit_audit::Via;
use baukit_auth::{
    access::{Caller, Permission},
    client_grant::{ManageUrl, RecheckError, recheck_credential},
    credential_usage::{
        GrantLimitReached, erase_owner_credential_usage, purge_credential_usage, usage_day,
    },
    erase_owner_api_tokens, purges,
};
use baukit_test::{
    DifferentialConfig, DifferentialRng, DifferentialSubject, InMemoryCredentialUsage,
    assert_differential,
};
use jiff::{SignedDuration, Timestamp};
use jiff_sqlx::ToSqlx as _;
use proptest::prelude::*;
use sqlx::PgPool;
use uuid::Uuid;

use crate::credential_recheck::{
    FixedClock, NOTES_READ, NOTES_WRITE, PATIENCE, TestError, client_id_of, delete_notes, fixture,
    insert_note, instant, note_count, owner, token_caller, wait_for_blocked_update, writer,
};

const NOTES_DELETE: Permission = Permission::new("notes:delete");
const OWNERS: u64 = 2;
pub const CREDENTIALS: u64 = 3;
const MAX_LIMIT: u32 = 3;
pub const HOURS: u64 = 60;

/// One transaction that writes, `at_h` hours after a midnight in UTC.
#[derive(Clone, Copy, Debug)]
struct Write {
    owner: u64,
    credential: u64,
    /// 0 is no limit.
    limit: u32,
    at_h: u64,
    commits: bool,
}

/// The counted writes of the day after the transaction, or the denial.
type Observed = Result<u64, GrantLimitReached>;

pub fn owner_id(slot: u64) -> Uuid {
    Uuid::from_u128((u128::from(slot) + 1) << 64)
}

pub fn credential_id(owner: u64, slot: u64) -> Uuid {
    Uuid::from_u128((u128::from(owner) << 32) + u128::from(slot) + 1)
}

/// The credential in `slot`: even slots are API tokens, odd ones OAuth clients.
pub fn via(id: Uuid, slot: u64) -> Via {
    if slot.is_multiple_of(2) {
        Via::ApiToken(id)
    } else {
        Via::OauthClient(id)
    }
}

pub fn at(hours: u64) -> Timestamp {
    let midnight: Timestamp = "2026-12-30T00:00:00Z".parse().expect("valid test instant");
    midnight + SignedDuration::from_hours(i64::try_from(hours).unwrap_or(0))
}

fn generate(rng: &mut DifferentialRng) -> Write {
    Write {
        owner: rng.below(OWNERS),
        credential: rng.below(CREDENTIALS),
        limit: u32::try_from(rng.below(u64::from(MAX_LIMIT) + 1)).unwrap_or(0),
        at_h: rng.below(HOURS),
        commits: rng.below(3) > 0,
    }
}

impl DifferentialSubject<Write> for InMemoryCredentialUsage {
    type Output = Observed;

    async fn apply(&mut self, write: &Write) -> Observed {
        apply_in_memory(self, *write)
    }
}

fn apply_in_memory(usage: &mut InMemoryCredentialUsage, write: Write) -> Observed {
    let owner_id = owner_id(write.owner);
    let credential_id = credential_id(write.owner, write.credential);
    let mut transaction = usage.clone();
    transaction.count_write(
        owner_id,
        credential_id,
        NonZeroU32::new(write.limit),
        at(write.at_h),
    )?;
    if write.commits {
        *usage = transaction;
    }
    Ok(usage.writes(owner_id, credential_id, at(write.at_h)))
}

pub struct Database(pub PgPool);

impl Database {
    pub async fn emptied(pool: &PgPool) -> Result<Self, TestError> {
        sqlx::raw_sql(
            "TRUNCATE api_tokens, client_grants, credential_usage, pending_actions, spend_holds,
             owners, notes",
        )
        .execute(pool)
        .await?;
        for owner in 0..OWNERS {
            sqlx::query("INSERT INTO owners (id) VALUES ($1)")
                .bind(owner_id(owner))
                .execute(pool)
                .await?;
            for slot in 0..CREDENTIALS {
                insert_credential(pool, owner, slot).await?;
            }
        }
        Ok(Self(pool.clone()))
    }

    async fn write(&self, write: Write) -> Result<Observed, TestError> {
        let (owner_id, id) = (
            owner_id(write.owner),
            credential_id(write.owner, write.credential),
        );
        let via = via(id, write.credential);
        let table = match via {
            Via::ApiToken(_) => "api_tokens",
            _ => "client_grants",
        };
        set_limit(&self.0, table, id, NonZeroU32::new(write.limit)).await?;
        let clock = FixedClock(at(write.at_h));
        let mut transaction = self.0.begin().await?;
        let checked =
            recheck_credential(&mut transaction, owner_id, via, &[NOTES_WRITE], &clock).await;
        if write.commits && checked.is_ok() {
            transaction.commit().await?;
        } else {
            transaction.rollback().await?;
        }
        match checked {
            Ok(()) => Ok(Ok(counted(&self.0, owner_id, id, clock.0).await?)),
            Err(RecheckError::LimitReached(denial)) => Ok(Err(denial)),
            Err(other) => Err(other.into()),
        }
    }
}

impl DifferentialSubject<Write> for Database {
    type Output = Observed;

    async fn apply(&mut self, write: &Write) -> Observed {
        self.write(*write).await.expect("database")
    }
}

async fn insert_credential(pool: &PgPool, owner: u64, slot: u64) -> Result<(), TestError> {
    let insert = if slot.is_multiple_of(2) {
        "INSERT INTO api_tokens
             (id, owner_id, name, token_hash, token_prefix, grants, created_at, expires_at)
         VALUES ($1, $2, 'CLI', sha256($3::text::bytea), 'bk_test', $4, $5, $6)"
    } else {
        "INSERT INTO client_grants
             (id, owner_id, issuer, client_id, permissions, created_at, expires_at)
         VALUES ($1, $2, 'https://id.example', $3, $4, $5, $6)"
    };
    let id = credential_id(owner, slot);
    sqlx::query(insert)
        .bind(id)
        .bind(owner_id(owner))
        .bind(id.to_string())
        .bind(vec![NOTES_WRITE.as_str()])
        .bind(at(0).to_sqlx())
        .bind(at(HOURS + 1).to_sqlx())
        .execute(pool)
        .await?;
    Ok(())
}

async fn set_limit(
    pool: &PgPool,
    table: &'static str,
    id: Uuid,
    limit: Option<NonZeroU32>,
) -> Result<(), sqlx::Error> {
    let update = match table {
        "api_tokens" => "UPDATE api_tokens SET write_limit_per_day = $2 WHERE id = $1",
        _ => "UPDATE client_grants SET write_limit_per_day = $2 WHERE id = $1",
    };
    sqlx::query(update)
        .bind(id)
        .bind(limit.map(|limit| i64::from(limit.get())))
        .execute(pool)
        .await?;
    Ok(())
}

async fn counted(
    pool: &PgPool,
    owner_id: Uuid,
    credential_id: Uuid,
    now: Timestamp,
) -> Result<u64, TestError> {
    let writes: Option<i64> = sqlx::query_scalar(
        "SELECT writes FROM credential_usage
         WHERE owner_id = $1 AND credential_id = $2 AND day = $3",
    )
    .bind(owner_id)
    .bind(credential_id)
    .bind(usage_day(now).to_sqlx())
    .fetch_optional(pool)
    .await?;
    Ok(u64::try_from(writes.unwrap_or(0))?)
}

async fn check(
    pool: &PgPool,
    caller: &Caller,
    owner_id: Uuid,
    needed: &[Permission],
    now: Timestamp,
) -> Result<(), RecheckError> {
    let mut transaction = pool.begin().await?;
    caller
        .recheck(&mut transaction, owner_id, needed, &FixedClock(now))
        .await?;
    Ok(transaction.commit().await?)
}

fn writes() -> impl Strategy<Value = Vec<Write>> {
    let write = (
        0..OWNERS,
        0..CREDENTIALS,
        0..=MAX_LIMIT,
        0..HOURS,
        any::<bool>(),
    )
        .prop_map(|(owner, credential, limit, at_h, commits)| Write {
            owner,
            credential,
            limit,
            at_h,
            commits,
        });
    prop::collection::vec(write, 0..80)
}

proptest! {
    /// A write passes exactly when fewer writes than its limit committed for the same credential on
    /// the same day. A rolled back or refused write leaves no count.
    #[test]
    fn a_write_passes_while_the_committed_writes_of_its_day_are_below_the_limit(
        writes in writes(),
    ) {
        let mut usage = InMemoryCredentialUsage::new();
        let mut committed = Vec::new();
        for write in writes {
            let key = (write.owner, write.credential, write.at_h / 24);
            let before = committed.iter().filter(|counted| **counted == key).count();
            let has_room = write.limit == 0 || before < usize::try_from(write.limit)?;
            let observed = apply_in_memory(&mut usage, write);
            prop_assert_eq!(observed.is_ok(), has_room);
            if has_room && write.commits {
                committed.push(key);
            }
            let after = committed.iter().filter(|counted| **counted == key).count();
            let stored = usage.writes(
                owner_id(write.owner),
                credential_id(write.owner, write.credential),
                at(write.at_h),
            );
            prop_assert_eq!(stored, u64::try_from(after)?);
        }
    }
}

#[tokio::test]
async fn generated_streams_reach_the_limit_a_rollback_and_a_second_day() {
    let mut rng = DifferentialRng::new(1);
    let mut usage = InMemoryCredentialUsage::new();
    let mut outcomes = BTreeSet::new();
    for _ in 0..DifferentialConfig::default().steps {
        let write = generate(&mut rng);
        outcomes.insert(match usage.apply(&write).await {
            Err(_) => "refused",
            Ok(_) if !write.commits => "rolled back",
            Ok(_) if write.at_h >= 24 => "another day",
            Ok(_) => "counted",
        });
    }
    let all = ["another day", "counted", "refused", "rolled back"];
    assert_eq!(outcomes, BTreeSet::from(all));
}

#[tokio::test]
async fn a_reached_limit_answers_429_with_its_reset() -> Result<(), TestError> {
    let limit = NonZeroU32::new(20).ok_or("not zero")?;
    let manage_url = ManageUrl::new("https://app.example/settings/permissions")?;
    let denial = GrantLimitReached::new(limit, instant()).with_manage_url(Some(manage_url));
    let response = RecheckError::LimitReached(denial).into_response();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await?)?;
    assert_eq!(body["error"]["code"], "grant_limit_reached");
    assert_eq!(
        body["error"]["details"],
        serde_json::json!({
            "limit": 20,
            "resetsAt": "2026-09-28T00:00:00Z",
            "manageUrl": "https://app.example/settings/permissions",
        })
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn postgres_counts_like_the_fake_on_generated_streams() -> Result<(), TestError> {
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
async fn a_limit_of_one_allows_one_write_a_day_and_every_read() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let owner_id = owner(&pool).await?;
    let client = writer(&pool, owner_id).await?;
    let id = client_id_of(&client);
    set_limit(&pool, "client_grants", id, Some(NonZeroU32::MIN)).await?;
    check(&pool, &client, owner_id, &[NOTES_READ], instant()).await?;
    assert_eq!(counted(&pool, owner_id, id, instant()).await?, 0);

    let needed = [NOTES_READ, NOTES_WRITE];
    check(&pool, &client, owner_id, &needed, instant()).await?;
    let refused = check(&pool, &client, owner_id, &needed, instant()).await;
    assert!(matches!(refused, Err(RecheckError::LimitReached(_))));
    assert_eq!(counted(&pool, owner_id, id, instant()).await?, 1);
    check(&pool, &client, owner_id, &[NOTES_READ], instant()).await?;

    let refused = check(&pool, &client, owner_id, &[NOTES_DELETE], instant()).await;
    assert!(matches!(refused, Err(RecheckError::GrantRequired(_))));

    let midnight = GrantLimitReached::new(NonZeroU32::MIN, instant()).resets_at();
    let refused = check(
        &pool,
        &client,
        owner_id,
        &needed,
        midnight - SignedDuration::from_nanos(1),
    )
    .await;
    assert!(matches!(refused, Err(RecheckError::LimitReached(_))));
    check(&pool, &client, owner_id, &needed, midnight).await?;

    set_limit(&pool, "client_grants", id, NonZeroU32::new(2)).await?;
    check(&pool, &client, owner_id, &needed, instant()).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn of_two_parallel_writes_with_room_for_one_only_one_commits() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    for (first_commits, earlier_writes) in [(true, 0), (false, 0), (true, 1), (false, 1)] {
        let owner_id = owner(&pool).await?;
        let (token, token_id, _) = token_caller(&pool, owner_id).await?;
        let limit = NonZeroU32::new(earlier_writes + 1);
        set_limit(&pool, "api_tokens", token_id, limit).await?;
        for _ in 0..earlier_writes {
            check(&pool, &token, owner_id, &[NOTES_WRITE], instant()).await?;
        }

        let clock = FixedClock(instant());
        let mut first = pool.begin().await?;
        insert_note(&mut first, owner_id).await?;
        token
            .recheck(&mut first, owner_id, &[NOTES_WRITE], &clock)
            .await?;
        let second = {
            let (pool, token) = (pool.clone(), token.clone());
            tokio::spawn(async move {
                let mut second = pool.begin().await?;
                insert_note(&mut second, owner_id).await?;
                token
                    .recheck(&mut second, owner_id, &[NOTES_WRITE], &clock)
                    .await?;
                Ok::<_, RecheckError>(second.commit().await?)
            })
        };
        wait_for_blocked_update(&pool).await?;
        if first_commits {
            first.commit().await?;
        } else {
            first.rollback().await?;
        }
        let second = tokio::time::timeout(PATIENCE, second).await??;
        if first_commits {
            assert!(matches!(second, Err(RecheckError::LimitReached(_))));
        } else {
            second?;
        }
        assert_eq!(note_count(&pool, owner_id).await?, 1);
        let writes = counted(&pool, owner_id, token_id, instant()).await?;
        assert_eq!(writes, u64::from(earlier_writes) + 1);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erasure_waits_for_the_first_write_of_a_day_and_leaves_no_count() -> Result<(), TestError>
{
    let (_container, pool) = fixture().await?;
    let owner_id = owner(&pool).await?;
    let (token, token_id, _) = token_caller(&pool, owner_id).await?;
    let mut setup = pool.acquire().await?;
    insert_note(&mut setup, owner_id).await?;

    let mut write = pool.begin().await?;
    delete_notes(&mut write, owner_id).await?;
    let erasing = {
        let pool = pool.clone();
        tokio::spawn(async move {
            let mut erasure = pool.begin().await?;
            delete_notes(&mut erasure, owner_id).await?;
            erase_owner_api_tokens(&mut *erasure, owner_id).await?;
            let counts = erase_owner_credential_usage(&mut *erasure, owner_id).await?;
            sqlx::query("DELETE FROM owners WHERE id = $1")
                .bind(owner_id)
                .execute(&mut *erasure)
                .await?;
            erasure.commit().await?;
            Ok::<_, sqlx::Error>(counts)
        })
    };
    wait_for_blocked_update(&pool).await?;
    let clock = FixedClock(instant());
    token
        .recheck(&mut write, owner_id, &[NOTES_WRITE], &clock)
        .await?;
    write.commit().await?;
    assert_eq!(tokio::time::timeout(PATIENCE, erasing).await???, 1);
    assert_eq!(counted(&pool, owner_id, token_id, instant()).await?, 0);
    let refused = check(&pool, &token, owner_id, &[NOTES_WRITE], instant()).await;
    assert!(matches!(refused, Err(RecheckError::InactiveToken)));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_daily_purge_deletes_counts_of_days_more_than_30_days_ago() -> Result<(), TestError> {
    let (_container, pool) = fixture().await?;
    let owner_id = owner(&pool).await?;
    let (token, token_id, _) = token_caller(&pool, owner_id).await?;
    let day = |days: i64| instant() - SignedDuration::from_hours(24 * days);
    for days in [0, 30, 31, 32] {
        check(&pool, &token, owner_id, &[NOTES_WRITE], day(days)).await?;
    }
    let first = purge_credential_usage(&pool, day(30), NonZeroU32::MIN).await?;
    assert_eq!(first, 1);
    assert_eq!(counted(&pool, owner_id, token_id, day(32)).await?, 0);

    let purges = purges(&pool);
    let purge = purges
        .as_slice()
        .iter()
        .find(|purge| purge.table() == "credential_usage")
        .ok_or("the purge is in the daily run")?;
    assert_eq!(purge.batch(instant()).await?.deleted, 1);
    assert_eq!(counted(&pool, owner_id, token_id, day(31)).await?, 0);
    assert_eq!(counted(&pool, owner_id, token_id, day(30)).await?, 1);
    assert_eq!(counted(&pool, owner_id, token_id, instant()).await?, 1);
    Ok(())
}
