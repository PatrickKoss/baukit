use std::collections::BTreeSet;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use baukit_audit::Via;
use baukit_core::clock::Clock;
use baukit_http::ApiError;
use jiff::Timestamp;
use jiff_sqlx::Timestamp as SqlTimestamp;
use sqlx::PgConnection;
use thiserror::Error;
use uuid::Uuid;

use self::postgres::{hold_api_token, hold_client_grant};
use super::GrantRequired;
use crate::{
    AuthRejection,
    access::{Action, Caller, Permission},
    axum_integration::identity_unavailable,
    credential_usage::{
        CredentialLimits, GrantLimitReached, count_write, limit_from_sql, usage_day,
    },
};

mod own_token;
mod postgres;
mod spend;

pub use own_token::{OwnTokenRow, recheck_own_token};
pub use spend::reserve_spend;

/// Error code of a spend whose operation ID was used before.
const OPERATION_REUSED_CODE: &str = "operation_id_reused";

/// Why [`recheck_credential`] or [`reserve_spend`] refused. Roll the transaction back.
#[derive(Debug, Error)]
pub enum RecheckError {
    /// The grant of the OAuth client is revoked, expired or replaced, or it lacks a permission.
    #[error(transparent)]
    GrantRequired(GrantRequired),
    /// The API token is revoked, expired or deleted.
    #[error("the API token is no longer active")]
    InactiveToken,
    /// The caller has no stored credential, or never had one of the permissions.
    #[error("the caller may not do this")]
    PermissionDenied,
    /// The credential allows the write, but reached its daily limit of writes or of spending.
    #[error(transparent)]
    LimitReached(GrantLimitReached),
    /// The operation ID of [`reserve_spend`] belongs to another spend, or to one that was returned.
    /// Reserve again with a new ID.
    #[error("the operation ID was used before")]
    OperationReused,
    /// The credential could not be read.
    #[error("the credential could not be read")]
    Database(#[from] sqlx::Error),
}

impl IntoResponse for RecheckError {
    fn into_response(self) -> Response {
        match self {
            Self::GrantRequired(denial) => denial.into_response(),
            Self::InactiveToken => AuthRejection::InvalidToken.into_response(),
            Self::PermissionDenied => AuthRejection::PermissionDenied.into_response(),
            Self::LimitReached(denial) => denial.into_response(),
            Self::OperationReused => ApiError::new(
                StatusCode::CONFLICT,
                OPERATION_REUSED_CODE,
                "The operation ID was used before",
            )
            .into_response(),
            Self::Database(_) => identity_unavailable().with_cause(self).into_response(),
        }
    }
}

struct Credential {
    permissions: BTreeSet<String>,
    expires_at: Option<SqlTimestamp>,
    ended: bool,
    limits: CredentialLimits,
}

type CredentialRow = (
    Vec<String>,
    Option<SqlTimestamp>,
    bool,
    Option<i64>,
    Option<i64>,
);

impl TryFrom<CredentialRow> for Credential {
    type Error = sqlx::Error;

    fn try_from(row: CredentialRow) -> Result<Self, Self::Error> {
        let (permissions, expires_at, ended, write_limit, spend_limit) = row;
        Ok(Self {
            permissions: permissions.into_iter().collect(),
            expires_at,
            ended,
            limits: CredentialLimits {
                write_limit_per_day: limit_from_sql(write_limit)?,
                spend_limit_per_day: limit_from_sql(spend_limit)?,
            },
        })
    }
}

impl Credential {
    fn is_active(&self, clock: &impl Clock) -> bool {
        !self.ended
            && self
                .expires_at
                .is_none_or(|expires_at| expires_at.to_jiff() > clock.now())
    }

    fn missing(&self, needed: &[Permission]) -> Vec<String> {
        needed
            .iter()
            .map(|needed| needed.as_str())
            .filter(|needed| !self.permissions.contains(*needed))
            .map(str::to_owned)
            .collect()
    }
}

/// Checks inside a write transaction that the credential `via` still allows `needed`, and keeps it
/// that way until the transaction ends.
///
/// A revoke or a change of the credential waits until the transaction ends. One that came first makes
/// this call fail, and then the caller must roll back. So a write never commits after its revoke.
///
/// Call it after the product's own statements and before the transaction records an audit entry, then
/// commit. A revoke locks the grant first and the audit chain second, so a transaction that records
/// first can deadlock with it. The user's revoke waits until the transaction ends, so keep it short.
///
/// An API token is read from `api_tokens`. For a table of the product's own, use
/// [`recheck_own_token`].
///
/// A session and the service itself have no such credential and pass. For a request, use
/// [`Caller::recheck`]. For a job that an agent started, store the [`Via`] of the caller in the
/// payload and pass it here. End the job as cancelled on every error but
/// [`RecheckError::Database`] and [`RecheckError::LimitReached`]. After the latter the job may run
/// again from [`GrantLimitReached::resets_at`] on.
///
/// # Daily limit
///
/// A call that names a permission whose action is not `read` counts one write of the credential for
/// the day of `clock` in UTC. Call it once per write. Rolling back takes the count back. A write that
/// never calls it is not counted, and no limit stops it. The counter row is locked until the
/// transaction ends, so the writes of one credential run one after the other from here on.
///
/// # Errors
///
/// Returns [`RecheckError`] when the credential does not allow all of `needed`, reached its daily
/// limit, belongs to another account or cannot be read.
pub async fn recheck_credential(
    connection: &mut PgConnection,
    owner_id: Uuid,
    via: Via,
    needed: &[Permission],
    clock: &impl Clock,
) -> Result<(), RecheckError> {
    let Some(held) = hold(connection, owner_id, via, needed, clock).await? else {
        return Ok(());
    };
    count(connection, owner_id, held, needed, clock.now()).await
}

/// The credential of a write, whose row stays locked until the transaction ends.
#[derive(Clone, Copy)]
struct Held {
    id: Uuid,
    limits: CredentialLimits,
}

/// Locks the credential `via` when it allows `needed`. A caller without a credential has nothing to
/// lock.
async fn hold(
    connection: &mut PgConnection,
    owner_id: Uuid,
    via: Via,
    needed: &[Permission],
    clock: &impl Clock,
) -> Result<Option<Held>, RecheckError> {
    match via {
        Via::Session | Via::System => Ok(None),
        Via::OauthClient(id) => {
            let grant = hold_client_grant(connection, owner_id, id)
                .await?
                .filter(|grant| grant.is_active(clock))
                .ok_or_else(|| RecheckError::GrantRequired(GrantRequired::new(Vec::new(), None)))?;
            let missing = grant.missing(needed);
            if !missing.is_empty() {
                return Err(RecheckError::GrantRequired(GrantRequired::new(
                    missing, None,
                )));
            }
            Ok(Some(Held {
                id,
                limits: grant.limits,
            }))
        }
        Via::ApiToken(id) => {
            let token = hold_api_token(connection, owner_id, id)
                .await?
                .filter(|token| token.is_active(clock))
                .ok_or(RecheckError::InactiveToken)?;
            if !token.missing(needed).is_empty() {
                return Err(RecheckError::PermissionDenied);
            }
            Ok(Some(Held {
                id,
                limits: token.limits,
            }))
        }
    }
}

async fn count(
    connection: &mut PgConnection,
    owner_id: Uuid,
    held: Held,
    needed: &[Permission],
    now: Timestamp,
) -> Result<(), RecheckError> {
    if needed
        .iter()
        .all(|needed| needed.action() == Some(Action::Read))
    {
        return Ok(());
    }
    let limit = held.limits.write_limit_per_day;
    let counted = count_write(connection, owner_id, held.id, usage_day(now), limit).await?;
    match limit {
        Some(limit) if !counted => Err(RecheckError::LimitReached(GrantLimitReached::new(
            limit, now,
        ))),
        _ => Ok(()),
    }
}

impl Caller {
    /// Checks inside a write transaction that this caller still may use `needed`, and keeps it that
    /// way until the transaction ends.
    ///
    /// Call it before the transaction records an audit entry. [`recheck_credential`] describes the
    /// locks and the daily limit that it counts. A session passes. A caller that
    /// [`from_principal`](Self::from_principal) made from the scopes of a token is refused, because it
    /// has no stored grant that a user could revoke.
    ///
    /// ```
    /// use baukit_auth::{access::{Caller, Permission}, client_grant::RecheckError};
    /// use baukit_core::clock::Clock;
    /// use sqlx::PgPool;
    /// use uuid::Uuid;
    ///
    /// const NOTES_DELETE: Permission = Permission::new("notes:delete");
    ///
    /// async fn delete_note(
    ///     pool: &PgPool,
    ///     caller: &Caller,
    ///     owner_id: Uuid,
    ///     note_id: Uuid,
    ///     clock: &impl Clock,
    /// ) -> Result<(), RecheckError> {
    ///     let mut transaction = pool.begin().await?;
    ///     sqlx::query("DELETE FROM notes WHERE owner_id = $1 AND id = $2")
    ///         .bind(owner_id)
    ///         .bind(note_id)
    ///         .execute(&mut *transaction)
    ///         .await?;
    ///     caller
    ///         .recheck(&mut transaction, owner_id, &[NOTES_DELETE], clock)
    ///         .await?;
    ///     Ok(transaction.commit().await?)
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`RecheckError`] when the caller may not use all of `needed` any more, when it reached
    /// its daily limit, or when the credential cannot be read.
    pub async fn recheck(
        &self,
        connection: &mut PgConnection,
        owner_id: Uuid,
        needed: &[Permission],
        clock: &impl Clock,
    ) -> Result<(), RecheckError> {
        let via = self.via_for(needed)?;
        recheck_credential(connection, owner_id, via, needed, clock)
            .await
            .map_err(|error| self.with_settings_page(error))
    }

    fn via_for(&self, needed: &[Permission]) -> Result<Via, RecheckError> {
        if let Some(denial) = self.grant_required(needed) {
            return Err(RecheckError::GrantRequired(denial));
        }
        self.via()
            .filter(|_| needed.iter().all(|needed| self.may(*needed)))
            .ok_or(RecheckError::PermissionDenied)
    }

    fn with_settings_page(&self, error: RecheckError) -> RecheckError {
        match error {
            RecheckError::GrantRequired(denial) => RecheckError::GrantRequired(GrantRequired::new(
                denial.missing().to_vec(),
                self.manage_url().cloned(),
            )),
            RecheckError::LimitReached(denial) => {
                RecheckError::LimitReached(denial.with_manage_url(self.manage_url().cloned()))
            }
            other => other,
        }
    }
}
