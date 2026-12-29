//! Feed scopes for the security events that no request scope covers: a sign-in, and the first use of
//! an OAuth client, which the grant check stores during authentication.

use baukit_audit::{AuditAction, AuditError, AuditEvents, Via};
use baukit_auth::client_grant::{
    ClientGrant, ClientGrantChange, ClientGrantChangeError, ClientGrantStore,
    ClientGrantStoreError, NewClientGrant, ReplacementGrant,
};
use baukit_erasure::{FeedScope, WriteFence, with_security_feed};
use jiff::Timestamp;
use jiff_sqlx::Timestamp as StoredTimestamp;
use uuid::Uuid;

use crate::PostgresUserRepository;

impl PostgresUserRepository {
    async fn scope_of_owner(
        &self,
        owner: Uuid,
        via: Via,
    ) -> Result<Option<FeedScope>, sqlx::Error> {
        let mut connection = baukit_ops::acquire(&self.pool).await?;
        let account = sqlx::query_as(
            "SELECT user_id, subject, created_at FROM user_identities WHERE user_id = $1",
        )
        .bind(owner)
        .fetch_optional(&mut *connection)
        .await?;
        Ok(account.map(|account| self.scope(account, via)))
    }

    async fn scope_of_subject(
        &self,
        subject: &str,
        via: Via,
    ) -> Result<Option<FeedScope>, sqlx::Error> {
        let mut connection = baukit_ops::acquire(&self.pool).await?;
        let account = sqlx::query_as(
            "SELECT user_id, subject, created_at FROM user_identities WHERE subject = $1",
        )
        .bind(subject)
        .fetch_optional(&mut *connection)
        .await?;
        Ok(account.map(|account| self.scope(account, via)))
    }

    fn scope(
        &self,
        (id, subject, created_at): (Uuid, String, StoredTimestamp),
        via: Via,
    ) -> FeedScope {
        let created_at = Some(created_at.to_jiff());
        let fence = WriteFence::new(self.erasures.clone(), subject, created_at);
        FeedScope::new(id, via, fence)
    }
}

/// Shows the first grant of an OAuth client in the activity feed of its account.
#[derive(Clone)]
pub struct FeedClientGrants<G> {
    grants: G,
    users: PostgresUserRepository,
}

impl<G> FeedClientGrants<G> {
    /// `grants` records its audit entries through a `FeedAuditEvents`.
    #[must_use]
    pub const fn new(grants: G, users: PostgresUserRepository) -> Self {
        Self { grants, users }
    }
}

impl<G: ClientGrantStore> ClientGrantStore for FeedClientGrants<G> {
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn find_or_create(
        &self,
        first: NewClientGrant,
    ) -> Result<ClientGrant, ClientGrantStoreError> {
        let scope = self
            .users
            .scope_of_owner(first.owner_id, Via::System)
            .await
            .map_err(ClientGrantStoreError::new)?;
        match scope {
            Some(scope) => with_security_feed(scope, self.grants.find_or_create(first)).await,
            None => self.grants.find_or_create(first).await,
        }
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn touch_last_used(
        &self,
        owner_id: Uuid,
        grant_id: Uuid,
        used_at: Timestamp,
    ) -> Result<(), ClientGrantStoreError> {
        self.grants
            .touch_last_used(owner_id, grant_id, used_at)
            .await
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn change(
        &self,
        owner_id: Uuid,
        grant_id: Uuid,
        change: ClientGrantChange,
        now: Timestamp,
    ) -> Result<Option<ClientGrant>, ClientGrantChangeError> {
        self.grants.change(owner_id, grant_id, change, now).await
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn revoke(
        &self,
        owner_id: Uuid,
        grant_id: Uuid,
        revoked_at: Timestamp,
    ) -> Result<bool, ClientGrantStoreError> {
        self.grants.revoke(owner_id, grant_id, revoked_at).await
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn reconnect(
        &self,
        owner_id: Uuid,
        grant_id: Uuid,
        replacement: ReplacementGrant,
    ) -> Result<Option<ClientGrant>, ClientGrantStoreError> {
        self.grants.reconnect(owner_id, grant_id, replacement).await
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn list_for_owner(
        &self,
        owner_id: Uuid,
        now: Timestamp,
    ) -> Result<Vec<ClientGrant>, ClientGrantStoreError> {
        self.grants.list_for_owner(owner_id, now).await
    }
}

/// Shows sign-ins in the activity feed of their account.
///
/// A new account gets its row with its first request, after its first sign-in, so the feed starts
/// with the second one. The audit log has both.
#[derive(Clone)]
pub struct FeedSignIns<A> {
    events: A,
    users: PostgresUserRepository,
}

impl<A> FeedSignIns<A> {
    /// `events` is a `FeedAuditEvents`.
    #[must_use]
    pub const fn new(events: A, users: PostgresUserRepository) -> Self {
        Self { events, users }
    }
}

impl<A: AuditEvents> AuditEvents for FeedSignIns<A> {
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn record(&self, action: AuditAction<'_>, at: Timestamp) -> Result<(), AuditError> {
        let AuditAction::Login { account, .. } = &action else {
            return self.events.record(action, at).await;
        };
        match self.users.scope_of_subject(account, Via::Session).await? {
            Some(scope) => with_security_feed(scope, self.events.record(action, at)).await,
            None => self.events.record(action, at).await,
        }
    }
}
