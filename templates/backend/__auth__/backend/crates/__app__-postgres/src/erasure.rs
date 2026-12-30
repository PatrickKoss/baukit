use baukit_audit::{
    FeedOwner, PostgresActivityLog, PostgresAuditEvents, TransactionalActivityLog as _,
};
use baukit_auth::{
    client_grant::erase_owner_client_grants,
    credential_usage::{erase_owner_credential_usage, erase_owner_spend_holds},
    erase_owner_api_tokens,
    pending_action::erase_owner_pending_actions,
};
use baukit_core::error_text::{into_sqlx_error, sqlx_error_without_values};
use baukit_data_subject::consent::withdraw_and_erase_consents;
use baukit_sync::trace::SyncTrace;
use jiff::Timestamp;
use uuid::Uuid;

use crate::{credentials, sync_owner_id};

/// Deletes the rows of an account in the transaction of its erasure.
#[derive(Clone, Debug)]
pub struct PostgresProfileErasure {
    audit: PostgresAuditEvents,
    feed: PostgresActivityLog,
    sync_trace: SyncTrace,
{% if context.platform %}    identity_domain: Option<String>,
{% endif %}}

impl PostgresProfileErasure {
    /// Records the withdrawal of each active consent through `audit` and deletes the account from
    /// `feed`. `audit` writes no copies to the feed, or a withdrawal would create it again.
    #[must_use]
    pub fn new(audit: PostgresAuditEvents, feed: PostgresActivityLog) -> Self {
        Self {
            audit,
            feed,
            sync_trace: SyncTrace::disabled(),
{% if context.platform %}            identity_domain: None,
{% endif %}        }
    }

    #[must_use]
    pub fn with_sync_trace(mut self, sync_trace: SyncTrace) -> Self {
        self.sync_trace = sync_trace;
        self
    }
{% if context.platform %}
    /// Erases and fences the hub's subject `<identity_domain>|<subject>` together with the account.
    #[must_use]
    pub fn with_identity_domain(mut self, identity_domain: Option<String>) -> Self {
        self.identity_domain = identity_domain;
        self
    }

    fn suite_subject(&self, subject: &str) -> Option<String> {
        self.identity_domain
            .as_ref()
            .map(|domain| format!("{domain}|{subject}"))
    }
{% endif %}
    /// Takes its locks in the order of the writes, or an erasure and a write can deadlock: the
    /// pending actions, the sync counter and the items, the credentials and their counts, the feed,
    /// the account row, the audit log.
    async fn erase_account(
        &self,
        work: &mut baukit_erasure::PgUnitOfWork,
        subject: &str,
    ) -> Result<(), sqlx::Error> {
        let connection = work.connection();
{% if context.platform %}        let suite_subject = self.suite_subject(subject);
        for entitled in std::iter::once(subject).chain(suite_subject.as_deref()) {
            baukit_suite::platform::PostgresEntitlementCache::forget_in_transaction(
                entitled, connection,
            )
            .await
            .map_err(into_sqlx_error)?;
        }
{% endif %}        let account = credentials::user_id(&mut *connection, subject).await?;
        if let Some(user_id) = account {
            erase_owner_pending_actions(&mut *connection, user_id).await?;
        }
        let owner = sync_owner_id(subject);
        sqlx::query("SELECT 1 FROM sync_revisions WHERE owner_id = $1 FOR UPDATE")
            .bind(owner)
            .execute(&mut *connection)
            .await?;
        sqlx::query("DELETE FROM items WHERE owner_id = $1")
            .bind(owner)
            .execute(&mut *connection)
            .await?;
        if let Some(revision) = retire_sync_cursors(&mut *connection, owner).await? {
            self.sync_trace.erased(owner, revision).await;
        }
        baukit_auth::browser_session::erase_profile_browser_sessions(&mut *connection, subject)
            .await?;
        if let Some(user_id) = account {
            erase_owner_client_grants(&mut *connection, user_id).await?;
            erase_owner_api_tokens(&mut *connection, user_id).await?;
            erase_owner_spend_holds(&mut *connection, user_id).await?;
            erase_owner_credential_usage(&mut *connection, user_id).await?;
            self.feed
                .forget_in(&mut *connection, FeedOwner::Account(user_id))
                .await
                .map_err(into_sqlx_error)?;
        }
        sqlx::query("DELETE FROM user_identities WHERE subject = $1")
            .bind(subject)
            .execute(&mut *connection)
            .await?;
        withdraw_and_erase_consents(connection, &self.audit, subject, Timestamp::now())
            .await
            .map_err(into_sqlx_error)?;
        Ok(())
    }
}

impl baukit_erasure::ProductErasure for PostgresProfileErasure {
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn erase(
        &self,
        work: &mut baukit_erasure::PgUnitOfWork,
        subject: &str,
    ) -> Result<(), sqlx::Error> {
        self.erase_account(work, subject)
            .await
            .map_err(sqlx_error_without_values)
    }
{% if context.platform %}
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn further_subjects(
        &self,
        _work: &mut baukit_erasure::PgUnitOfWork,
        subject: &str,
    ) -> Result<Vec<String>, sqlx::Error> {
        Ok(self.suite_subject(subject).into_iter().collect())
    }
{% endif %}}

/// Keeps the erased owner's counter and raises its purge horizon past every revision it handed
/// out, so a device still holding a cursor from before the erasure gets `resync_required`
/// instead of pulling nothing after the account comes back. Returns that revision, `None` for an
/// owner that never wrote.
async fn retire_sync_cursors(
    connection: &mut sqlx::PgConnection,
    owner: Uuid,
) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar(
        "WITH retired AS ( \
             UPDATE sync_revisions SET last_revision = last_revision + 1 \
             WHERE owner_id = $1 RETURNING owner_id, last_revision \
         ) \
         INSERT INTO sync_purge_horizons (owner_id, horizon_revision) \
         SELECT owner_id, last_revision FROM retired \
         ON CONFLICT (owner_id) DO UPDATE \
         SET horizon_revision = EXCLUDED.horizon_revision, updated_at = now() \
         RETURNING horizon_revision",
    )
    .bind(owner)
    .fetch_optional(connection)
    .await
}
