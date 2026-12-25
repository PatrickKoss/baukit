use baukit_auth::{
    ApiTokenAuditAccount, ApiTokenStoreError, Principal,
    access::{Caller, Permission},
    client_grant::{GrantOwner, GrantOwnerError, RecheckError},
};
use baukit_core::clock::SystemClock;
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

/// Checks that the caller still may use `needed`, and holds its token or grant until the
/// transaction ends.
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
    let user_id = user_id(&mut *connection, subject)
        .await
        .map_err(RepositoryError::unavailable)?
        .ok_or(RepositoryError::PermissionDenied)?;
    caller
        .recheck(connection, user_id, needed, &SystemClock)
        .await
        .map_err(|error| match error {
            RecheckError::GrantRequired(denial) => RepositoryError::GrantRequired(denial),
            RecheckError::InactiveToken => RepositoryError::InactiveToken,
            RecheckError::PermissionDenied => RepositoryError::PermissionDenied,
            error => RepositoryError::unavailable(error),
        })
}

{% if context.worker %}/// Names the credential that a job acts for.
pub(crate) async fn requester(
    connection: &mut PgConnection,
    caller: &Caller,
    subject: &str,
) -> Result<Requester, RepositoryError> {
    let via = caller.via().ok_or(RepositoryError::PermissionDenied)?;
    let user_id = if caller.is_session() {
        None
    } else {
        user_id(connection, subject)
            .await
            .map_err(RepositoryError::unavailable)?
    };
    Ok(Requester { user_id, via })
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
        sqlx::query_scalar("SELECT subject FROM user_identities WHERE user_id = $1")
            .bind(owner_id)
            .fetch_one(&mut *connection)
            .await
            .map_err(ApiTokenStoreError::internal)
    }
}
