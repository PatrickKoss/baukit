use std::collections::BTreeSet;

use baukit_audit::Via;
use baukit_core::clock::Clock;
use jiff::Timestamp;

use super::RecheckError;
use crate::access::{Caller, Permission};

/// The row of an API token that the product keeps in its own table instead of `api_tokens`.
///
/// Read it with `FOR SHARE` in the transaction of the write, with the owner or tenant in the `WHERE`
/// clause. Without the lock a revoke can commit between this read and the commit of the write.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OwnTokenRow {
    permissions: BTreeSet<String>,
    expires_at: Option<Timestamp>,
    is_revoked: bool,
}

impl OwnTokenRow {
    /// Takes the permissions, the expiry and the revoke as the row has them now.
    #[must_use]
    pub fn new<I, T>(permissions: I, expires_at: Option<Timestamp>, is_revoked: bool) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        Self {
            permissions: permissions.into_iter().map(Into::into).collect(),
            expires_at,
            is_revoked,
        }
    }

    fn is_active(&self, clock: &impl Clock) -> bool {
        !self.is_revoked
            && self
                .expires_at
                .is_none_or(|expires_at| expires_at > clock.now())
    }
}

/// Decides for a job what [`recheck_credential`](super::recheck_credential) decides, for an API token
/// in the product's own table.
///
/// `row` is `None` when the token is gone. Call it at the same place in the transaction, and end the
/// job as cancelled on an error. For a request, use [`Caller::recheck_own_token`].
///
/// # Errors
///
/// Returns [`RecheckError::InactiveToken`] for a missing, revoked or expired token and
/// [`RecheckError::PermissionDenied`] when it lacks one of `needed`.
pub fn recheck_own_token(
    row: Option<&OwnTokenRow>,
    needed: &[Permission],
    clock: &impl Clock,
) -> Result<(), RecheckError> {
    let token = row
        .filter(|token| token.is_active(clock))
        .ok_or(RecheckError::InactiveToken)?;
    if needed
        .iter()
        .all(|needed| token.permissions.contains(needed.as_str()))
    {
        Ok(())
    } else {
        Err(RecheckError::PermissionDenied)
    }
}

impl Caller {
    /// Checks inside a write transaction that this API token still may use `needed`, when the product
    /// keeps its tokens in its own table.
    ///
    /// Use it where [`via`](Self::via) is [`Via::ApiToken`], whose id names the row to read. For every
    /// other caller use [`recheck`](Self::recheck), which reads `api_tokens` for an API token.
    ///
    /// ```
    /// use baukit_audit::Via;
    /// use baukit_auth::{
    ///     access::{Caller, Permission},
    ///     client_grant::{OwnTokenRow, RecheckError},
    /// };
    /// use baukit_core::clock::Clock;
    /// use jiff_sqlx::Timestamp;
    /// use sqlx::PgConnection;
    /// use uuid::Uuid;
    ///
    /// type Row = (Vec<String>, Option<Timestamp>, bool);
    ///
    /// async fn recheck(
    ///     connection: &mut PgConnection,
    ///     caller: &Caller,
    ///     tenant_id: Uuid,
    ///     needed: &[Permission],
    ///     clock: &impl Clock,
    /// ) -> Result<(), RecheckError> {
    ///     let Some(Via::ApiToken(id)) = caller.via() else {
    ///         return caller.recheck(connection, tenant_id, needed, clock).await;
    ///     };
    ///     let row: Option<Row> = sqlx::query_as(
    ///         "SELECT permissions, expires_at, revoked_at IS NOT NULL
    ///          FROM agent_tokens WHERE tenant_id = $1 AND id = $2 FOR SHARE",
    ///     )
    ///     .bind(tenant_id)
    ///     .bind(id)
    ///     .fetch_optional(connection)
    ///     .await?;
    ///     let row = row.map(|(permissions, expires_at, is_revoked)| {
    ///         OwnTokenRow::new(permissions, expires_at.map(Timestamp::to_jiff), is_revoked)
    ///     });
    ///     caller.recheck_own_token(row.as_ref(), needed, clock)
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`RecheckError::InactiveToken`] for a missing, revoked or expired token. Returns
    /// [`RecheckError::PermissionDenied`] when the caller is no API token, or when the caller or the row
    /// lacks one of `needed`, [`RecheckError::MustAskFirst`] when the caller has to ask for one, and
    /// [`RecheckError::SelectionUnsupported`] when the caller is limited to chosen objects.
    pub fn recheck_own_token(
        &self,
        row: Option<&OwnTokenRow>,
        needed: &[Permission],
        clock: &impl Clock,
    ) -> Result<(), RecheckError> {
        let is_token = matches!(self.via(), Some(Via::ApiToken(_)));
        if !is_token || !needed.iter().all(|needed| self.may(*needed)) {
            return Err(RecheckError::PermissionDenied);
        }
        if let Some(denial) = self.selection_unsupported(needed, false) {
            return Err(RecheckError::SelectionUnsupported(denial));
        }
        if let Some(denial) = self.must_ask_first(needed) {
            return Err(RecheckError::MustAskFirst(denial));
        }
        recheck_own_token(row, needed, clock)
    }
}
