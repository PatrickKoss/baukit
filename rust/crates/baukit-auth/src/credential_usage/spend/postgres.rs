use std::num::NonZeroU32;

use baukit_core::clock::Clock;
use jiff::{Timestamp, civil::Date};
use jiff_sqlx::ToSqlx;
use sqlx::{PgConnection, PgExecutor};
use uuid::Uuid;

use super::Spend;
use crate::credential_usage::{limit_to_sql, usage_day};

/// Stores the hold of a spend. Returns `false` when the owner has one with this operation ID.
///
/// It waits for a concurrent transaction that stores the same one.
pub(crate) async fn insert_hold(
    connection: &mut PgConnection,
    owner_id: Uuid,
    credential_id: Uuid,
    day: Date,
    spend: Spend,
) -> Result<bool, sqlx::Error> {
    let inserted = sqlx::query(
        "INSERT INTO spend_holds (owner_id, operation_id, credential_id, day, units)
         VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (owner_id, operation_id) DO NOTHING",
    )
    .bind(owner_id)
    .bind(spend.operation_id)
    .bind(credential_id)
    .bind(day.to_sqlx())
    .bind(i64::from(spend.units))
    .execute(connection)
    .await?
    .rows_affected();
    Ok(inserted > 0)
}

/// Returns whether the hold with this operation ID is the same spend and still counts, or `None` when
/// there is no such hold.
pub(crate) async fn is_repeated(
    connection: &mut PgConnection,
    owner_id: Uuid,
    credential_id: Uuid,
    spend: Spend,
) -> Result<Option<bool>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT credential_id = $3 AND units = $4 AND returned_at IS NULL
         FROM spend_holds WHERE owner_id = $1 AND operation_id = $2",
    )
    .bind(owner_id)
    .bind(spend.operation_id)
    .bind(credential_id)
    .bind(i64::from(spend.units))
    .fetch_optional(connection)
    .await
}

/// Adds `units` to `day`. Returns `false` and adds nothing when that passes `limit`.
///
/// The insert checks no limit, because `ON CONFLICT` does not see the row that it inserts. So the
/// caller refuses `units` above the limit first.
pub(crate) async fn add_units(
    connection: &mut PgConnection,
    owner_id: Uuid,
    credential_id: Uuid,
    day: Date,
    units: u32,
    limit: Option<NonZeroU32>,
) -> Result<bool, sqlx::Error> {
    let added = sqlx::query(
        "INSERT INTO credential_usage AS used (owner_id, credential_id, day, spent)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (owner_id, credential_id, day) DO UPDATE SET spent = used.spent + $4
         WHERE $5::bigint IS NULL OR used.spent <= $5 - $4",
    )
    .bind(owner_id)
    .bind(credential_id)
    .bind(day.to_sqlx())
    .bind(i64::from(units))
    .bind(limit.map(limit_to_sql))
    .execute(connection)
    .await?
    .rows_affected();
    Ok(added > 0)
}

/// Gives the units of a hold back to the day on which they were counted.
///
/// Call it when the hub refused the reservation or released it, in the transaction that stores this
/// outcome. A settled reservation keeps its units, also when it charged less.
///
/// Returns `false` and changes nothing when the hold was returned before, does not exist, or the daily
/// purge deleted it. So a repeat is safe, and the call needs no check whether the caller was a session.
///
/// # Errors
///
/// Returns any database error unchanged.
pub async fn return_spend<'e, E>(
    executor: E,
    owner_id: Uuid,
    operation_id: Uuid,
    clock: &impl Clock,
) -> Result<bool, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    sqlx::query_scalar(
        "WITH returned AS (
             UPDATE spend_holds SET returned_at = $3
             WHERE owner_id = $1 AND operation_id = $2 AND returned_at IS NULL
             RETURNING credential_id, day, units
         ), counted AS (
             UPDATE credential_usage AS used SET spent = used.spent - returned.units
             FROM returned
             WHERE used.owner_id = $1 AND used.credential_id = returned.credential_id
               AND used.day = returned.day
         )
         SELECT EXISTS (SELECT 1 FROM returned)",
    )
    .bind(owner_id)
    .bind(operation_id)
    .bind(clock.now().to_sqlx())
    .fetch_one(executor)
    .await
}

/// Deletes the spend holds of every credential of one account and returns how many rows went.
///
/// An owner foreign key with `ON DELETE CASCADE` does the same. In an erasure, call it before
/// [`erase_owner_credential_usage`](crate::credential_usage::erase_owner_credential_usage), because a
/// spend locks its hold before the count.
///
/// # Errors
///
/// Returns any database error unchanged.
pub async fn erase_owner_spend_holds<'e, E>(executor: E, owner_id: Uuid) -> Result<u64, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let deleted = sqlx::query("DELETE FROM spend_holds WHERE owner_id = $1")
        .bind(owner_id)
        .execute(executor)
        .await?
        .rows_affected();
    Ok(deleted)
}

/// Deletes one batch of the spend holds of days before the day of `cutoff`.
///
/// Returns the number of deleted rows. Call it again until it returns less than `limit`. Rows locked
/// by a concurrent writer are skipped, not waited on.
///
/// # Errors
///
/// Returns any database error unchanged.
pub async fn purge_spend_holds<'e, E>(
    executor: E,
    cutoff: Timestamp,
    limit: NonZeroU32,
) -> Result<u64, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let deleted = sqlx::query(
        "WITH batch AS MATERIALIZED (
             SELECT owner_id, operation_id FROM spend_holds
             WHERE day < $1
             ORDER BY day
             LIMIT $2
             FOR UPDATE SKIP LOCKED
         )
         DELETE FROM spend_holds
         WHERE (owner_id, operation_id) IN (SELECT owner_id, operation_id FROM batch)",
    )
    .bind(usage_day(cutoff).to_sqlx())
    .bind(i64::from(limit.get()))
    .execute(executor)
    .await?
    .rows_affected();
    Ok(deleted)
}
