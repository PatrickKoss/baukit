use baukit_auth::{
    ApiTokenAuditAccount, ApiTokenStoreError, Principal,
    access::{Caller, Permission, Touches},
    client_grant::{GrantOwner, GrantOwnerError, RecheckError},
};
use baukit_core::clock::SystemClock;
use baukit_erasure::ErasureError;
use sqlx::PgConnection;
use uuid::Uuid;

{% if context.worker %}use {{ context.app_crate }}_ports::Requester;
{% endif %}use {{ context.app_crate }}_ports::{RepositoryError, UserRepository as _};

use crate::PostgresUserRepository;

/// The account row that API tokens and client grants of `subject` belong to.
pub(crate) async fn user_id(
    connection: &mut PgConnection,
    subject: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar("SELECT user_id FROM user_identities WHERE subject = $1")
        .bind(subject)
        .fetch_optional(connection)
        .await
}

/// The subject of the account row `user_id`.
pub(crate) async fn subject(
    connection: &mut PgConnection,
    user_id: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT subject FROM user_identities WHERE user_id = $1")
        .bind(user_id)
        .fetch_optional(connection)
        .await
}

/// The account row of `subject`, created when it is missing. Call it behind the erasure fence.
pub(crate) async fn ensure_user_id(
    connection: &mut PgConnection,
    subject: &str,
) -> Result<Uuid, sqlx::Error> {
    if let Some(known) = user_id(&mut *connection, subject).await? {
        return Ok(known);
    }
    sqlx::query_scalar(
        "INSERT INTO user_identities (user_id, subject) VALUES ($1, $2) \
         ON CONFLICT (subject) DO UPDATE SET subject = EXCLUDED.subject \
         RETURNING user_id",
    )
    .bind(Uuid::now_v7())
    .bind(subject)
    .fetch_one(connection)
    .await
}

/// The account row of a caller whose token or grant hangs on it.
async fn credential_owner(
    connection: &mut PgConnection,
    subject: &str,
) -> Result<Uuid, RepositoryError> {
    user_id(connection, subject)
        .await
        .map_err(RepositoryError::unavailable)?
        .ok_or(RepositoryError::PermissionDenied)
}

fn recheck_error(error: RecheckError) -> RepositoryError {
    match error {
        RecheckError::GrantRequired(denial) => RepositoryError::GrantRequired(denial),
        RecheckError::InactiveToken => RepositoryError::InactiveToken,
        RecheckError::PermissionDenied => RepositoryError::PermissionDenied,
        RecheckError::MustAskFirst(denial) => RepositoryError::MustAskFirst(denial),
        RecheckError::SelectionUnsupported(denial) => RepositoryError::SelectionUnsupported(denial),
        RecheckError::OutsideSelection => RepositoryError::OutsideSelection,
        RecheckError::LimitReached(denial) => RepositoryError::GrantLimitReached(denial),
        error => RepositoryError::unavailable(error),
    }
}

/// Checks that the caller still may use `needed`, and holds its token or grant until the
/// transaction ends. It names no object, so it refuses a caller that the user limited to chosen ones.
///
/// Call it after the statements of the write and before an audit entry. A revoke locks the
/// credential first and the audit log second, so the other order can deadlock.
pub(crate) async fn recheck(
    connection: &mut PgConnection,
    caller: &Caller,
    subject: &str,
    needed: &[Permission],
) -> Result<(), RepositoryError> {
    if caller.is_session() {
        return Ok(());
    }
    let user_id = credential_owner(&mut *connection, subject).await?;
    caller
        .recheck(connection, user_id, needed, &SystemClock)
        .await
        .map_err(recheck_error)
}

/// Like [`recheck`], for a write that touched `touched`. The caller still has to reach these objects.
pub(crate) async fn recheck_objects(
    connection: &mut PgConnection,
    caller: &Caller,
    subject: &str,
    touched: &[Touches<'_>],
) -> Result<(), RepositoryError> {
    if caller.is_session() {
        return Ok(());
    }
    let user_id = credential_owner(&mut *connection, subject).await?;
    caller
        .recheck_objects(connection, user_id, touched, &SystemClock)
        .await
        .map_err(recheck_error)
}

{% if context.worker %}/// Names the credential that a job acts for and what its start needed. Only a session has no `user_id`.
/// A token or a client without a matched access rule starts no job.
pub(crate) async fn requester(
    connection: &mut PgConnection,
    caller: &Caller,
    subject: &str,
) -> Result<Requester, RepositoryError> {
    let via = caller.via().ok_or(RepositoryError::PermissionDenied)?;
    if caller.is_session() {
        return Ok(Requester {
            user_id: None,
            via,
            needed: None,
        });
    }
    let needed = caller.needed().ok_or(RepositoryError::PermissionDenied)?;
    Ok(Requester {
        user_id: Some(credential_owner(connection, subject).await?),
        via,
        needed: Some(needed.clone()),
    })
}

{% endif %}impl GrantOwner for PostgresUserRepository {
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn owner_of(&self, principal: &Principal) -> Result<Option<Uuid>, GrantOwnerError> {
        let mut connection = baukit_ops::acquire(&self.pool)
            .await
            .map_err(GrantOwnerError::new)?;
        let known = user_id(&mut connection, principal.subject())
            .await
            .map_err(GrantOwnerError::new)?;
        drop(connection);
        if known.is_some() {
            return Ok(known);
        }
        let created = self
            .resolve_subject(principal.subject().to_owned(), principal.authenticated_at())
            .await;
        match created {
            Ok(user) => Ok(Some(user.id)),
            Err(RepositoryError::ProfileErased) => Ok(None),
            Err(error) => Err(GrantOwnerError::new(error)),
        }
    }
}

impl ApiTokenAuditAccount for PostgresUserRepository {
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn subject_of(&self, owner_id: Uuid) -> Result<String, ApiTokenStoreError> {
        let mut connection = baukit_ops::acquire(&self.pool)
            .await
            .map_err(ApiTokenStoreError::internal)?;
        subject(&mut connection, owner_id)
            .await
            .map_err(ApiTokenStoreError::internal)?
            .ok_or_else(|| ApiTokenStoreError::internal(ErasureError::ProfileErased))
    }
}
