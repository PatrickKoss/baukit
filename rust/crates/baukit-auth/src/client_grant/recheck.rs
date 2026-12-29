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
use sqlx::{PgConnection, types::JsonValue};
use thiserror::Error;
use uuid::Uuid;

use self::postgres::{hold_api_token, hold_client_grant};
use super::{GRANT_REQUIRED_CODE, GrantRequired};
use crate::{
    AuthRejection,
    access::{Action, Caller, ChosenObjects, NotChosen, Permission, Touches, action_of},
    ask_first::{MUST_ASK_FIRST_CODE, MustAskFirst},
    axum_integration::identity_unavailable,
    chosen_objects::{SELECTION_UNSUPPORTED_CODE, SelectionUnsupported},
    credential_usage::{
        CredentialLimits, GRANT_LIMIT_REACHED_CODE, GrantLimitReached, count_write, limit_from_sql,
        usage_day,
    },
};

mod own_token;
mod postgres;
mod spend;
mod started_job;

pub use own_token::{OwnTokenRow, recheck_own_token};
pub use spend::reserve_spend;
pub use started_job::recheck_started_job;

const NOT_FOUND_CODE: &str = "not_found";
const INACTIVE_TOKEN_CODE: &str = "inactive_token";
const PERMISSION_DENIED_CODE: &str = "permission_denied";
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
    /// The user wants to approve each use of a needed permission, and nobody approved this one. Roll
    /// back, and store a [pending action](crate::pending_action) instead.
    #[error(transparent)]
    MustAskFirst(MustAskFirst),
    /// The user limited the credential to chosen objects, and the write cannot be limited to them.
    #[error(transparent)]
    SelectionUnsupported(SelectionUnsupported),
    /// The write touches an object that the user did not choose for the credential. Answer like for an
    /// object that does not exist.
    #[error("the object is not one of the chosen objects")]
    OutsideSelection,
    /// The credential could not be read.
    #[error("the credential could not be read")]
    Database(#[from] sqlx::Error),
}

impl RecheckError {
    /// Returns the code that a job stores when this error ends it, or `None` when the credential could
    /// not be read and the job has to run again.
    #[must_use]
    pub const fn refusal_code(&self) -> Option<&'static str> {
        match self {
            Self::GrantRequired(_) => Some(GRANT_REQUIRED_CODE),
            Self::InactiveToken => Some(INACTIVE_TOKEN_CODE),
            Self::PermissionDenied => Some(PERMISSION_DENIED_CODE),
            Self::LimitReached(_) => Some(GRANT_LIMIT_REACHED_CODE),
            Self::OperationReused => Some(OPERATION_REUSED_CODE),
            Self::MustAskFirst(_) => Some(MUST_ASK_FIRST_CODE),
            Self::SelectionUnsupported(_) => Some(SELECTION_UNSUPPORTED_CODE),
            Self::OutsideSelection => Some(NOT_FOUND_CODE),
            Self::Database(_) => None,
        }
    }
}

impl From<NotChosen> for RecheckError {
    fn from(refused: NotChosen) -> Self {
        match refused {
            NotChosen::Unsupported(permissions) => {
                Self::SelectionUnsupported(SelectionUnsupported::new(permissions, None))
            }
            NotChosen::Outside => Self::OutsideSelection,
        }
    }
}

impl IntoResponse for RecheckError {
    fn into_response(self) -> Response {
        match self {
            Self::GrantRequired(denial) => denial.into_response(),
            Self::InactiveToken => AuthRejection::InvalidToken.into_response(),
            Self::PermissionDenied => AuthRejection::PermissionDenied.into_response(),
            Self::LimitReached(denial) => denial.into_response(),
            Self::MustAskFirst(denial) => denial.into_response(),
            Self::SelectionUnsupported(denial) => denial.into_response(),
            Self::OutsideSelection => ApiError::not_found("Not found").into_response(),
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
    ask_first: BTreeSet<String>,
    chosen: ChosenObjects,
}

type CredentialRow = (
    Vec<String>,
    Option<SqlTimestamp>,
    bool,
    Option<i64>,
    Option<i64>,
    Vec<String>,
    JsonValue,
);

impl TryFrom<CredentialRow> for Credential {
    type Error = sqlx::Error;

    fn try_from(row: CredentialRow) -> Result<Self, Self::Error> {
        let (permissions, expires_at, ended, write_limit, spend_limit, ask_first, resources) = row;
        let chosen = serde_json::from_value(resources).ok();
        Ok(Self {
            permissions: permissions.into_iter().collect(),
            expires_at,
            ended: ended || chosen.is_none(),
            limits: CredentialLimits {
                write_limit_per_day: limit_from_sql(write_limit)?,
                spend_limit_per_day: limit_from_sql(spend_limit)?,
            },
            ask_first: ask_first.into_iter().collect(),
            chosen: chosen.unwrap_or_default(),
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

    fn missing(&self, needed: &[&str]) -> Vec<String> {
        needed
            .iter()
            .filter(|needed| !self.permissions.contains(**needed))
            .map(|&needed| needed.to_owned())
            .collect()
    }

    /// The last fence against a write to an object that is not chosen any more, or that nobody approved.
    /// The user may have changed both after the request passed the route.
    fn allows(self, id: Uuid, work: &Work<'_>) -> Result<Held, RecheckError> {
        self.chosen.check(work.needed, work.touched)?;
        let asks: Vec<_> = work
            .needed
            .iter()
            .filter(|needed| {
                work.approval == Approval::Missing && self.ask_first.contains(**needed)
            })
            .map(|&needed| needed.to_owned())
            .collect();
        if asks.is_empty() {
            Ok(Held {
                id,
                limits: self.limits,
            })
        } else {
            Err(RecheckError::MustAskFirst(MustAskFirst::new(asks, None)))
        }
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
/// [`Caller::recheck`]. For a job that an agent started, use [`recheck_started_job`]. End the job as
/// cancelled on every error but [`RecheckError::Database`] and [`RecheckError::LimitReached`]. After
/// the latter the job may run again from [`GrantLimitReached::resets_at`] on.
///
/// # Ask me first
///
/// It refuses a permission for which the user wants to approve each use, also when they turned that on
/// after the request passed its route. An approved action passes a check of its own, inside
/// [`PostgresPendingActionStore`](crate::pending_action::PostgresPendingActionStore) and
/// [`recheck_approved_send`](crate::pending_action::recheck_approved_send).
///
/// # Chosen objects
///
/// It names no object, so it refuses a credential that the user limited to chosen objects, with
/// [`RecheckError::SelectionUnsupported`]. A write that such a credential may do calls
/// [`recheck_credential_objects`] or [`Caller::recheck_objects`] instead.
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
    let work = Work {
        needed: &names(needed),
        touched: &[],
        approval: Approval::Missing,
    };
    recheck_work(connection, owner_id, via, work, clock).await
}

/// Like [`recheck_credential`], for a job that also works for a credential with chosen objects.
///
/// Store the objects with the [`Via`] in the payload, or read them from the rows that the job changes.
/// [`Caller::recheck_objects`] describes `touched`.
///
/// # Errors
///
/// Returns the errors of [`recheck_credential`], and [`RecheckError::OutsideSelection`] for an object
/// that the user did not choose or took away since.
pub async fn recheck_credential_objects(
    connection: &mut PgConnection,
    owner_id: Uuid,
    via: Via,
    touched: &[Touches<'_>],
    clock: &impl Clock,
) -> Result<(), RecheckError> {
    let work = Work {
        needed: &names(&permissions_of(touched)),
        touched,
        approval: Approval::Missing,
    };
    recheck_work(connection, owner_id, via, work, clock).await
}

fn permissions_of(touched: &[Touches<'_>]) -> Vec<Permission> {
    touched.iter().map(Touches::permission).collect()
}

/// What a write needs from its credential.
#[derive(Clone, Copy)]
pub(crate) struct Work<'a> {
    pub(crate) needed: &'a [&'a str],
    pub(crate) touched: &'a [Touches<'a>],
    pub(crate) approval: Approval,
}

/// Whether the user approved this write.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Approval {
    Missing,
    Given,
}

pub(crate) async fn recheck_work(
    connection: &mut PgConnection,
    owner_id: Uuid,
    via: Via,
    work: Work<'_>,
    clock: &impl Clock,
) -> Result<(), RecheckError> {
    let Some(held) = hold(connection, owner_id, via, work, clock).await? else {
        return Ok(());
    };
    count(connection, owner_id, held, work.needed, clock.now()).await
}

fn names(needed: &[Permission]) -> Vec<&'static str> {
    needed.iter().map(|needed| needed.as_str()).collect()
}

/// The credential of a write, whose row stays locked until the transaction ends.
#[derive(Clone, Copy)]
pub(crate) struct Held {
    id: Uuid,
    limits: CredentialLimits,
}

/// Locks the credential `via` when it allows `work`. A caller without a credential has nothing to
/// lock.
pub(crate) async fn hold(
    connection: &mut PgConnection,
    owner_id: Uuid,
    via: Via,
    work: Work<'_>,
    clock: &impl Clock,
) -> Result<Option<Held>, RecheckError> {
    match via {
        Via::Session | Via::System => Ok(None),
        Via::OauthClient(id) => {
            let grant = hold_client_grant(connection, owner_id, id)
                .await?
                .filter(|grant| grant.is_active(clock))
                .ok_or_else(|| RecheckError::GrantRequired(GrantRequired::new(Vec::new(), None)))?;
            let missing = grant.missing(work.needed);
            if !missing.is_empty() {
                return Err(RecheckError::GrantRequired(GrantRequired::new(
                    missing, None,
                )));
            }
            grant.allows(id, &work).map(Some)
        }
        Via::ApiToken(id) => {
            let token = hold_api_token(connection, owner_id, id)
                .await?
                .filter(|token| token.is_active(clock))
                .ok_or(RecheckError::InactiveToken)?;
            if !token.missing(work.needed).is_empty() {
                return Err(RecheckError::PermissionDenied);
            }
            token.allows(id, &work).map(Some)
        }
    }
}

async fn count(
    connection: &mut PgConnection,
    owner_id: Uuid,
    held: Held,
    needed: &[&str],
    now: Timestamp,
) -> Result<(), RecheckError> {
    if needed
        .iter()
        .all(|needed| action_of(needed) == Some(Action::Read))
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

    /// Like [`recheck`](Self::recheck), for a write that a caller with chosen objects may do.
    ///
    /// `touched` names the objects for each permission of the write. A selection that the user made
    /// smaller after the request passed its route refuses the write here. Read the objects from the rows
    /// that the statements of the transaction changed, and pass both containers of a move.
    ///
    /// ```
    /// use baukit_auth::{access::{Caller, Permission, Touches}, client_grant::RecheckError};
    /// use baukit_core::clock::Clock;
    /// use sqlx::PgPool;
    /// use uuid::Uuid;
    ///
    /// const NOTES_WRITE: Permission = Permission::new("notes:write").within("notebook");
    ///
    /// async fn move_note(
    ///     pool: &PgPool,
    ///     caller: &Caller,
    ///     owner_id: Uuid,
    ///     (note_id, to): (Uuid, Uuid),
    ///     clock: &impl Clock,
    /// ) -> Result<(), RecheckError> {
    ///     let mut transaction = pool.begin().await?;
    ///     let from: Option<Uuid> = sqlx::query_scalar(
    ///         "SELECT notebook_id FROM notes WHERE owner_id = $1 AND id = $2 FOR UPDATE",
    ///     )
    ///     .bind(owner_id)
    ///     .bind(note_id)
    ///     .fetch_optional(&mut *transaction)
    ///     .await?;
    ///     let Some(from) = from else {
    ///         return Err(RecheckError::OutsideSelection);
    ///     };
    ///     sqlx::query("UPDATE notes SET notebook_id = $3 WHERE owner_id = $1 AND id = $2")
    ///         .bind(owner_id)
    ///         .bind(note_id)
    ///         .bind(to)
    ///         .execute(&mut *transaction)
    ///         .await?;
    ///     let notebooks = [from, to];
    ///     let touched = [Touches::new(NOTES_WRITE, &notebooks)];
    ///     caller
    ///         .recheck_objects(&mut transaction, owner_id, &touched, clock)
    ///         .await?;
    ///     Ok(transaction.commit().await?)
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the errors of [`recheck`](Self::recheck). For a caller with chosen objects it returns
    /// [`RecheckError::OutsideSelection`] when one of the objects is not chosen, and
    /// [`RecheckError::SelectionUnsupported`] when a permission is not within a chosen type or names no
    /// object.
    pub async fn recheck_objects(
        &self,
        connection: &mut PgConnection,
        owner_id: Uuid,
        touched: &[Touches<'_>],
        clock: &impl Clock,
    ) -> Result<(), RecheckError> {
        let via = self.via_for(&permissions_of(touched))?;
        recheck_credential_objects(connection, owner_id, via, touched, clock)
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
            RecheckError::MustAskFirst(denial) => {
                RecheckError::MustAskFirst(denial.with_manage_url(self.manage_url().cloned()))
            }
            RecheckError::SelectionUnsupported(denial) => RecheckError::SelectionUnsupported(
                denial.with_manage_url(self.manage_url().cloned()),
            ),
            other => other,
        }
    }
}
