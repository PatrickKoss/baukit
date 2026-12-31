use baukit_audit::Via;
use baukit_core::clock::Clock;
use jiff_sqlx::ToSqlx;
use sqlx::{PgConnection, PgExecutor, PgPool, Row as _};
use uuid::Uuid;

use crate::{
    access::Touches,
    client_grant::{
        RecheckError,
        recheck::{Approval, Work, hold},
    },
};

use super::via_from_sql;

/// The right of one attempt to send an approved action.
///
/// [`claim_approved_send`] commits it once per action and hands it out only then. So whoever has it knows
/// that no earlier attempt sent anything. It lives in this process, and a crash loses it.
#[derive(Debug, Eq, PartialEq)]
#[must_use = "a claim that nobody uses is a send that never goes out"]
pub struct SendClaim {
    owner_id: Uuid,
    action_id: Uuid,
}

/// Claims the send of an approved action, once, and commits that before it returns.
///
/// Call it first in the job. `None` means that an earlier attempt has the claim, or that the account has no
/// such approved action. That attempt may have sent already, so end the job without a send and without
/// [`record_refused_send`]. A worker that dies between the claim and the send loses the send.
///
/// Where the provider drops a second request with the same idempotency key, a retry can go on with
/// [`repeat_approved_send`] instead.
///
/// It takes the pool and no transaction, because a claim that rolls back protects nothing.
///
/// ```no_run
/// use baukit_auth::{
///     client_grant::RecheckError,
///     pending_action::{claim_approved_send, recheck_approved_send, record_refused_send},
/// };
/// use baukit_core::clock::Clock;
/// use sqlx::PgPool;
/// use uuid::Uuid;
///
/// # async fn send_mail(_key: Uuid) -> bool { true }
/// async fn run_job(
///     pool: &PgPool,
///     owner_id: Uuid,
///     action_id: Uuid,
///     clock: &impl Clock,
/// ) -> Result<(), sqlx::Error> {
///     let Some(claim) = claim_approved_send(pool, owner_id, action_id, clock).await? else {
///         return Ok(());
///     };
///     let mut transaction = pool.begin().await?;
///     let refusal = match recheck_approved_send(&mut transaction, &claim, &[], clock).await {
///         Ok(_) if send_mail(action_id).await => return transaction.commit().await,
///         Ok(_) => "mail_refused",
///         Err(error) => error.refusal_code().unwrap_or("check_failed"),
///     };
///     transaction.rollback().await?;
///     record_refused_send(pool, claim, refusal, clock).await?;
///     Ok(())
/// }
/// ```
///
/// # Errors
///
/// Returns any database error unchanged. The claim may be stored then, and no attempt sends.
pub async fn claim_approved_send(
    pool: &PgPool,
    owner_id: Uuid,
    action_id: Uuid,
    clock: &impl Clock,
) -> Result<Option<SendClaim>, sqlx::Error> {
    let claimed = sqlx::query(
        "UPDATE pending_actions SET send_claimed_at = $3
         WHERE owner_id = $1 AND id = $2 AND state = 'done' AND send_claimed_at IS NULL",
    )
    .bind(owner_id)
    .bind(action_id)
    .bind(clock.now().to_sqlx())
    .execute(pool)
    .await?
    .rows_affected();
    Ok((claimed > 0).then_some(SendClaim {
        owner_id,
        action_id,
    }))
}

/// Checks inside a transaction of a job that a claimed action may still be sent, and keeps it that way
/// until the transaction ends.
///
/// Call it right before the send. It passes while the credential that asked is alive and still allows the
/// action. It counts no write, because the approval counted one, and it does not ask again. End the job on
/// every error, and store its [`refusal_code`](RecheckError::refusal_code) with [`record_refused_send`].
///
/// `touched` names the objects of the send for each permission of the action. Without them, the check
/// refuses a credential that the user limited to chosen objects.
///
/// The payload of the job is the only copy of what to send once the action is decided. Erase, export and
/// purge it like the action.
///
/// # Errors
///
/// Returns [`RecheckError::PermissionDenied`] when the account has no such approved action, also after an
/// erasure, and otherwise what
/// [`recheck_credential`](crate::client_grant::recheck_credential) returns for the credential.
pub async fn recheck_approved_send(
    connection: &mut PgConnection,
    claim: &SendClaim,
    touched: &[Touches<'_>],
    clock: &impl Clock,
) -> Result<Via, RecheckError> {
    let action = (claim.owner_id, claim.action_id);
    check(connection, action, touched, clock).await
}

/// Like [`recheck_approved_send`], for a retry of an action that an earlier attempt claimed.
///
/// **It allows a second send.** Call it only when the request to the provider carries the id of the action as
/// its idempotency key and the provider drops a repeated key. When it refuses, end the job and record nothing,
/// because the earlier attempt may have sent.
///
/// # Errors
///
/// Returns the errors of [`recheck_approved_send`], and [`RecheckError::PermissionDenied`] for an action that
/// nobody claimed or that [`record_refused_send`] closed.
pub async fn repeat_approved_send(
    connection: &mut PgConnection,
    owner_id: Uuid,
    action_id: Uuid,
    touched: &[Touches<'_>],
    clock: &impl Clock,
) -> Result<Via, RecheckError> {
    check(connection, (owner_id, action_id), touched, clock).await
}

async fn check(
    connection: &mut PgConnection,
    (owner_id, action_id): (Uuid, Uuid),
    touched: &[Touches<'_>],
    clock: &impl Clock,
) -> Result<Via, RecheckError> {
    let row = sqlx::query(
        "SELECT via_kind, credential_id, permissions FROM pending_actions
         WHERE owner_id = $1 AND id = $2 AND state = 'done'
           AND send_claimed_at IS NOT NULL AND refused_at IS NULL",
    )
    .bind(owner_id)
    .bind(action_id)
    .fetch_optional(&mut *connection)
    .await?
    .ok_or(RecheckError::PermissionDenied)?;
    let via = via_from_sql(&row)?;
    let permissions: Vec<String> = row.try_get("permissions")?;
    let needed: Vec<_> = permissions.iter().map(String::as_str).collect();
    let work = Work {
        needed: &needed,
        touched,
        approval: Approval::Given,
    };
    hold(connection, owner_id, via, work, clock).await?;
    Ok(via)
}

/// Stores that a claimed action was not sent, so the user sees "not sent".
///
/// It takes the claim, so only the attempt that knows that nothing went out can say so. `code` is the
/// [`refusal_code`](RecheckError::refusal_code) or a code of the product: at most 64 bytes. When the answer of
/// the provider got lost, record nothing, because the message may be out. Roll the transaction of the refused
/// check back first. Returns whether this call stored it.
///
/// # Errors
///
/// Returns any database error unchanged.
pub async fn record_refused_send<'e, E>(
    executor: E,
    claim: SendClaim,
    code: &str,
    clock: &impl Clock,
) -> Result<bool, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let SendClaim {
        owner_id,
        action_id,
    } = claim;
    let recorded = sqlx::query(
        "UPDATE pending_actions SET refused_at = $3, refusal = $4
         WHERE owner_id = $1 AND id = $2 AND send_claimed_at IS NOT NULL AND refused_at IS NULL",
    )
    .bind(owner_id)
    .bind(action_id)
    .bind(clock.now().to_sqlx())
    .bind(code)
    .execute(executor)
    .await?
    .rows_affected();
    Ok(recorded > 0)
}
