use std::collections::BTreeSet;

use axum::response::{IntoResponse, Response};
use baukit_audit::Via;
use baukit_core::clock::Clock;
use jiff_sqlx::Timestamp as SqlTimestamp;
use sqlx::PgConnection;
use thiserror::Error;
use uuid::Uuid;

use super::GrantRequired;
use crate::{
    AuthRejection,
    access::{Caller, Permission},
};

/// Why [`recheck_credential`] refused. Roll the transaction back.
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
            Self::Database(error) => {
                tracing::error!(%error, "a credential could not be read again");
                AuthRejection::Unavailable.into_response()
            }
        }
    }
}

struct Credential {
    permissions: BTreeSet<String>,
    expires_at: Option<SqlTimestamp>,
    ended: bool,
}

impl From<(Vec<String>, Option<SqlTimestamp>, bool)> for Credential {
    fn from((permissions, expires_at, ended): (Vec<String>, Option<SqlTimestamp>, bool)) -> Self {
        Self {
            permissions: permissions.into_iter().collect(),
            expires_at,
            ended,
        }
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
/// Call it last, right before the commit. Then the user's revoke waits for as short a time as
/// possible, and the transaction takes its locks in the order of an account erasure.
///
/// A session and the service itself have no such credential and pass. For a request, use
/// [`Caller::recheck`]. For a job that an agent started, store the [`Via`] of the caller in the
/// payload and pass it here. End the job as cancelled on every error but
/// [`RecheckError::Database`].
///
/// # Errors
///
/// Returns [`RecheckError`] when the credential does not allow all of `needed`, belongs to another
/// account or cannot be read.
pub async fn recheck_credential(
    connection: &mut PgConnection,
    owner_id: Uuid,
    via: Via,
    needed: &[Permission],
    clock: &impl Clock,
) -> Result<(), RecheckError> {
    match via {
        Via::Session | Via::System => Ok(()),
        Via::OauthClient(id) => {
            let grant = hold_client_grant(connection, owner_id, id)
                .await?
                .filter(|grant| grant.is_active(clock));
            let missing = match &grant {
                Some(grant) => grant.missing(needed),
                None => Vec::new(),
            };
            if grant.is_some() && missing.is_empty() {
                return Ok(());
            }
            Err(RecheckError::GrantRequired(GrantRequired::new(
                missing, None,
            )))
        }
        Via::ApiToken(id) => {
            let token = hold_api_token(connection, owner_id, id)
                .await?
                .filter(|token| token.is_active(clock))
                .ok_or(RecheckError::InactiveToken)?;
            if token.missing(needed).is_empty() {
                Ok(())
            } else {
                Err(RecheckError::PermissionDenied)
            }
        }
    }
}

impl Caller {
    /// Checks inside a write transaction that this caller still may use `needed`, and keeps it that
    /// way until the transaction ends.
    ///
    /// [`recheck_credential`] describes the locks. A session passes. A caller that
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
    /// Returns [`RecheckError`] when the caller may not use all of `needed` any more, or when the
    /// credential cannot be read.
    pub async fn recheck(
        &self,
        connection: &mut PgConnection,
        owner_id: Uuid,
        needed: &[Permission],
        clock: &impl Clock,
    ) -> Result<(), RecheckError> {
        if let Some(denial) = self.grant_required(needed) {
            return Err(RecheckError::GrantRequired(denial));
        }
        let via = self
            .via()
            .filter(|_| needed.iter().all(|needed| self.may(*needed)))
            .ok_or(RecheckError::PermissionDenied)?;
        recheck_credential(connection, owner_id, via, needed, clock)
            .await
            .map_err(|error| match error {
                RecheckError::GrantRequired(denial) => RecheckError::GrantRequired(
                    GrantRequired::new(denial.missing().to_vec(), self.manage_url().cloned()),
                ),
                other => other,
            })
    }
}

async fn hold_client_grant(
    connection: &mut PgConnection,
    owner_id: Uuid,
    id: Uuid,
) -> Result<Option<Credential>, sqlx::Error> {
    let row: Option<(Vec<String>, Option<SqlTimestamp>, bool)> = sqlx::query_as(
        "SELECT permissions, expires_at,
                revoked_at IS NOT NULL OR replaced_at IS NOT NULL OR resources <> '{}'::jsonb
         FROM client_grants WHERE owner_id = $1 AND id = $2 FOR SHARE",
    )
    .bind(owner_id)
    .bind(id)
    .fetch_optional(connection)
    .await?;
    Ok(row.map(Credential::from))
}

async fn hold_api_token(
    connection: &mut PgConnection,
    owner_id: Uuid,
    id: Uuid,
) -> Result<Option<Credential>, sqlx::Error> {
    let row: Option<(Vec<String>, Option<SqlTimestamp>, bool)> = sqlx::query_as(
        "SELECT grants, expires_at, revoked_at IS NOT NULL
         FROM api_tokens WHERE owner_id = $1 AND id = $2 FOR SHARE",
    )
    .bind(owner_id)
    .bind(id)
    .fetch_optional(connection)
    .await?;
    Ok(row.map(Credential::from))
}
