use baukit_audit::Via;
use baukit_core::clock::Clock;
use jiff_sqlx::ToSqlx;
use sqlx::{PgConnection, PgExecutor};
use uuid::Uuid;

use super::find_action;
use crate::{
    client_grant::{
        RecheckError,
        recheck::{Approval, hold},
    },
    pending_action::PendingActionState,
};

/// Checks inside the transaction of a job that an approved action may still be sent, and keeps it that
/// way until the transaction ends.
///
/// Call it right before the send, with the id of the action from the payload of the job. It passes
/// while the credential that asked is alive and still allows the action. It counts no write, because the
/// approval counted one, and it does not ask again. End the job on every error with a
/// [`refusal_code`](RecheckError::refusal_code), and store that code with [`record_refused_send`].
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
    owner_id: Uuid,
    action_id: Uuid,
    clock: &impl Clock,
) -> Result<Via, RecheckError> {
    let action = find_action(connection, owner_id, action_id)
        .await?
        .filter(|action| action.state == PendingActionState::Done)
        .ok_or(RecheckError::PermissionDenied)?;
    let needed: Vec<_> = action.permissions.iter().map(String::as_str).collect();
    hold(
        connection,
        owner_id,
        action.via,
        &needed,
        Approval::Given,
        clock,
    )
    .await?;
    Ok(action.via)
}

/// Stores that the job of an approved action did not send it, so the user sees "not sent".
///
/// `code` is the [`refusal_code`](RecheckError::refusal_code) or a code of the product: at most 64
/// bytes. The first refusal stays. Roll the transaction of the refused check back first. Returns whether
/// this call stored it.
///
/// # Errors
///
/// Returns any database error unchanged.
pub async fn record_refused_send<'e, E>(
    executor: E,
    owner_id: Uuid,
    action_id: Uuid,
    code: &str,
    clock: &impl Clock,
) -> Result<bool, sqlx::Error>
where
    E: PgExecutor<'e>,
{
    let recorded = sqlx::query(
        "UPDATE pending_actions SET refused_at = $3, refusal = $4
         WHERE owner_id = $1 AND id = $2 AND state = 'done' AND refused_at IS NULL",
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
