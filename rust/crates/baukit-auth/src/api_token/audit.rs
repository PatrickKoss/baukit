use std::{collections::BTreeSet, future::Future};

#[cfg(feature = "sqlx-postgres")]
use baukit_audit::TransactionalAuditEvents;
use baukit_audit::{AuditAction, AuditError, AuditEvents, Code};
use jiff::Timestamp;
#[cfg(feature = "sqlx-postgres")]
use sqlx::PgConnection;
use uuid::Uuid;

#[cfg(any(test, feature = "sqlx-postgres"))]
use super::ApiTokenService;
use super::{ApiToken, ApiTokenError, ApiTokenStoreError};

/// Maps a token owner to the authentication subject that login, export and erasure use.
///
/// [`ApiTokenVerifier`](super::ApiTokenVerifier) gives the principal this subject, and the audit entries of
/// a token name it, so an erasure of the subject forgets them.
pub trait ApiTokenAuditAccount: Send + Sync {
    /// # Errors
    ///
    /// [`ApiTokenStoreError`] when the owner cannot be resolved; the call then fails.
    fn subject_of(
        &self,
        owner_id: Uuid,
    ) -> impl Future<Output = Result<String, ApiTokenStoreError>> + Send;
}

/// The owner id is the authentication subject.
#[derive(Clone, Copy, Debug, Default)]
pub struct OwnerIdIsSubject;

impl ApiTokenAuditAccount for OwnerIdIsSubject {
    async fn subject_of(&self, owner_id: Uuid) -> Result<String, ApiTokenStoreError> {
        Ok(owner_id.to_string())
    }
}

#[derive(Clone, Debug)]
pub(super) struct TokenAudit<A, K> {
    pub(super) events: A,
    pub(super) account: K,
}

#[derive(Clone, Copy)]
pub(super) enum TokenChange<'a> {
    Created(&'a ApiToken),
    Revoked,
}

pub(crate) fn permission_codes(
    permissions: &BTreeSet<String>,
) -> Result<BTreeSet<Code>, AuditError> {
    permissions
        .iter()
        .map(|permission| Code::new(permission))
        .collect()
}

impl<A: AuditEvents, K: ApiTokenAuditAccount> TokenAudit<A, K> {
    pub(super) async fn record(
        &self,
        change: TokenChange<'_>,
        owner_id: Uuid,
        token_id: Uuid,
        at: Timestamp,
    ) -> Result<(), ApiTokenError> {
        let account = self
            .account
            .subject_of(owner_id)
            .await
            .map_err(ApiTokenError::Storage)?;
        let account = account.as_str();
        let recorded = match change {
            TokenChange::Created(token) => {
                let permissions = permission_codes(&token.grants).map_err(failed)?;
                let ask_first = permission_codes(&token.ask_first).map_err(failed)?;
                let created = AuditAction::ApiTokenCreated {
                    account,
                    token_id,
                    permissions: &permissions,
                    ask_first: &ask_first,
                };
                self.events.record(created, at).await
            }
            TokenChange::Revoked => {
                let revoked = AuditAction::ApiTokenRevoked { account, token_id };
                self.events.record(revoked, at).await
            }
        };
        recorded.map_err(failed)
    }
}

fn failed(error: AuditError) -> ApiTokenError {
    ApiTokenError::Storage(ApiTokenStoreError::internal(error))
}

#[cfg(feature = "sqlx-postgres")]
impl<S, A: TransactionalAuditEvents, K, C> ApiTokenService<S, A, K, C> {
    /// Records the creation of `token` on `connection`, the transaction that inserted it with
    /// [`insert_api_token`](crate::insert_api_token). So the token and its entry commit together or not at all.
    ///
    /// `subject` is the authentication subject of the owner, the name that an erasure forgets.
    ///
    /// # Errors
    ///
    /// [`ApiTokenError::Storage`] when the audit log fails. Roll the transaction back then.
    pub async fn record_created_in(
        &self,
        connection: &mut PgConnection,
        subject: &str,
        token: &ApiToken,
    ) -> Result<(), ApiTokenError> {
        let permissions = permission_codes(&token.grants).map_err(failed)?;
        let ask_first = permission_codes(&token.ask_first).map_err(failed)?;
        let action = AuditAction::ApiTokenCreated {
            account: subject,
            token_id: token.id,
            permissions: &permissions,
            ask_first: &ask_first,
        };
        self.audit
            .events
            .record_in(connection, action, token.created_at)
            .await
            .map_err(failed)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use jiff::SignedDuration;

    use super::{super::tests::MemoryStore, *};
    use crate::{NewApiToken, access::Permission};

    #[derive(Clone, Default)]
    struct RecordedCodes(Arc<Mutex<Vec<[BTreeSet<Code>; 2]>>>);

    impl AuditEvents for RecordedCodes {
        async fn record(&self, action: AuditAction<'_>, _at: Timestamp) -> Result<(), AuditError> {
            if let AuditAction::ApiTokenCreated {
                permissions,
                ask_first,
                ..
            } = action
            {
                let codes = [permissions.clone(), ask_first.clone()];
                self.0.lock().expect("codes").push(codes);
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_new_token_is_recorded_with_what_it_may_do_and_what_it_asks_for() {
        let audit = RecordedCodes::default();
        let now = Timestamp::UNIX_EPOCH;
        let request = NewApiToken::new(
            "Automation",
            ["records:delete", "records:read"],
            now + SignedDuration::from_hours(24),
        )
        .with_ask_first(["records:delete"]);
        ApiTokenService::new(Arc::new(MemoryStore::default()))
            .with_ask_first(&[Permission::new("records:delete").askable()])
            .with_audit_events(audit.clone())
            .issue_at(Uuid::now_v7(), request, now)
            .await
            .expect("issue");

        let codes = |names: &[&str]| -> BTreeSet<Code> {
            names
                .iter()
                .map(|name| Code::new(name).expect("code"))
                .collect()
        };
        assert_eq!(
            *audit.0.lock().expect("codes"),
            [[
                codes(&["records:delete", "records:read"]),
                codes(&["records:delete"])
            ]]
        );
    }
}
