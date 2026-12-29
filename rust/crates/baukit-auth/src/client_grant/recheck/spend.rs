use baukit_audit::Via;
use baukit_core::clock::Clock;
use sqlx::PgConnection;
use uuid::Uuid;

use super::{Approval, RecheckError, Work, count, hold, names};
use crate::{
    access::{Caller, Permission},
    credential_usage::{
        GrantLimitReached, Spend, SpendHold, add_units, insert_hold, is_repeated, spend_fits,
        usage_day,
    },
};

/// Checks inside a write transaction that the credential `via` still allows `needed`, and counts what
/// the operation is about to spend against its daily limit.
///
/// It replaces [`recheck_credential`](super::recheck_credential) in that transaction: it takes the
/// same locks, counts one write and belongs in the same place, last before the audit entry. Name a
/// permission with the action `spend` in `needed`. Read `clock` here, not in the handler, so a call
/// that waited for a lock counts on the day on which it writes.
///
/// The credit service is another server, so its reservation comes after this transaction:
///
/// 1. This call and the product's row of the operation commit together.
/// 2. Reserve the credits with the operation ID as the idempotency key.
/// 3. When the service refuses or releases the reservation, store that and call
///    [`return_spend`](crate::credential_usage::return_spend) in one transaction.
///
/// A crash after step 1 leaves the units counted, so the limit is never passed. The retry calls this
/// function again with the same ID, which counts nothing, or returns the units.
///
/// A session and the service itself have no credential, so nothing counts for them. A credential that
/// the user limited to chosen objects cannot spend.
///
/// # Errors
///
/// Returns [`RecheckError`] when the credential does not allow all of `needed`, reached one of its
/// daily limits, belongs to another account or cannot be read, and
/// [`RecheckError::OperationReused`] when another spend has the operation ID. Roll the transaction
/// back.
pub async fn reserve_spend(
    connection: &mut PgConnection,
    owner_id: Uuid,
    via: Via,
    needed: &[Permission],
    spend: Spend,
    clock: &impl Clock,
) -> Result<SpendHold, RecheckError> {
    let work = (via, needed, Approval::Missing);
    reserve(connection, owner_id, work, spend, clock).await
}

/// An approved spend counts no write here, because the store of the pending actions counts one after
/// the runner.
async fn reserve(
    connection: &mut PgConnection,
    owner_id: Uuid,
    (via, needed, approval): (Via, &[Permission], Approval),
    spend: Spend,
    clock: &impl Clock,
) -> Result<SpendHold, RecheckError> {
    let needed = &names(needed)[..];
    let work = Work {
        needed,
        touched: &[],
        approval,
    };
    let Some(held) = hold(connection, owner_id, via, work, clock).await? else {
        return Ok(SpendHold::Uncounted);
    };
    let now = clock.now();
    let counts_write = approval == Approval::Missing;
    if spend.units == 0 {
        if counts_write {
            count(connection, owner_id, held, needed, now).await?;
        }
        return Ok(SpendHold::Uncounted);
    }
    let (day, limit) = (usage_day(now), held.limits.spend_limit_per_day);
    let refused = |limit| RecheckError::LimitReached(GrantLimitReached::for_spend(limit, now));
    let exceeded = limit.filter(|limit| !spend_fits(0, spend.units, *limit));
    let is_new =
        exceeded.is_none() && insert_hold(connection, owner_id, held.id, day, spend).await?;
    if !is_new {
        let repeated = is_repeated(connection, owner_id, held.id, spend).await?;
        return match (repeated, exceeded) {
            (Some(true), _) => Ok(SpendHold::Repeated),
            (None, Some(limit)) => Err(refused(limit)),
            _ => Err(RecheckError::OperationReused),
        };
    }
    if counts_write {
        count(connection, owner_id, held, needed, now).await?;
    }
    let added = add_units(connection, owner_id, held.id, day, spend.units, limit).await?;
    match limit {
        Some(limit) if !added => Err(refused(limit)),
        _ => Ok(SpendHold::Counted),
    }
}

impl Caller {
    /// Checks inside a write transaction that this caller still may use `needed`, and counts what the
    /// operation is about to spend against the daily limit of its credential.
    ///
    /// Call it instead of [`Caller::recheck`]. [`reserve_spend`] describes the order of the steps.
    ///
    /// It also works for the caller that
    /// [`ActionRunner::run_in`](crate::pending_action::ActionRunner::run_in) gets, last in that method.
    /// There it does not ask again and counts no write, because the approval counts one. Use the id of
    /// the pending action as the operation ID.
    ///
    /// ```
    /// use baukit_auth::{
    ///     access::{Caller, Permission},
    ///     client_grant::RecheckError,
    ///     credential_usage::Spend,
    /// };
    /// use baukit_core::clock::Clock;
    /// use sqlx::PgPool;
    /// use uuid::Uuid;
    ///
    /// const REPORTS_WRITE: Permission = Permission::new("reports:write");
    /// const CREDITS_SPEND: Permission = Permission::new("credits:spend");
    ///
    /// async fn order_report(
    ///     pool: &PgPool,
    ///     caller: &Caller,
    ///     owner_id: Uuid,
    ///     spend: Spend,
    ///     clock: &impl Clock,
    /// ) -> Result<(), RecheckError> {
    ///     let mut transaction = pool.begin().await?;
    ///     sqlx::query("INSERT INTO reports (owner_id, id) VALUES ($1, $2)")
    ///         .bind(owner_id)
    ///         .bind(spend.operation_id)
    ///         .execute(&mut *transaction)
    ///         .await?;
    ///     let needed = [REPORTS_WRITE, CREDITS_SPEND];
    ///     caller
    ///         .reserve_spend(&mut transaction, owner_id, &needed, spend, clock)
    ///         .await?;
    ///     Ok(transaction.commit().await?)
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`RecheckError`] like [`reserve_spend`], with the settings page of the caller.
    pub async fn reserve_spend(
        &self,
        connection: &mut PgConnection,
        owner_id: Uuid,
        needed: &[Permission],
        spend: Spend,
        clock: &impl Clock,
    ) -> Result<SpendHold, RecheckError> {
        let via = self.via_for(needed)?;
        let approval = if self.is_approved() {
            Approval::Given
        } else {
            Approval::Missing
        };
        reserve(connection, owner_id, (via, needed, approval), spend, clock)
            .await
            .map_err(|error| self.with_settings_page(error))
    }
}
