//! The ports of an account in [`TestPorts`](super::ports::TestPorts), each with a variant per
//! adapter that a test runs on.

use std::{num::NonZeroU32, sync::Arc};

use baukit_audit::{
    ActivityAction, ActivityEntry, ActivityError, ActivityFilter, ActivityLog, AuditAction,
    AuditError, AuditEvents, FeedOwner, MemoryActivityLog, NewActivity, NoAuditEvents,
    PostgresActivityLog, PostgresAuditEvents, TransactionalAuditEvents,
};
use baukit_auth::{
    ApiToken, ApiTokenAuditAccount, ApiTokenRecord, ApiTokenStore, ApiTokenStoreError, Principal,
    StoredApiToken,
    access::Caller,
    chosen_objects::{
        SelectableObject, SelectableObjects, SelectableObjectsError, SelectablePage,
        SelectableQuery,
    },
    client_grant::{
        ClientGrant, ClientGrantChange, ClientGrantChangeError, ClientGrantStore,
        ClientGrantStoreError, GrantOwner, GrantOwnerError, NewClientGrant, ReplacementGrant,
    },
    pending_action::{NewPendingAction, PendingAction, PendingActionError, PendingActionStore},
};
use baukit_core::pagination::{Page, PageParams};
use baukit_data_subject::{
    activity::{ActivityLabels, LabelSet, WantedLabels},
    consent::{ConsentChange, ConsentError, ConsentRecord, ConsentStore, InMemoryConsentStore},
};
use baukit_test::{
    InMemoryApiTokenStore, InMemoryClientGrantStore, InMemoryPendingActionStore,
    InMemorySelectableObjects,
};
use jiff::Timestamp;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::failing::{FailingConsentStore, FailingUserRepository};

use {{ context.app_crate }}_bin::InMemoryUserRepository;
use {{ context.app_crate }}_bin::ProductActivityLabels;
use {{ context.app_crate }}_bin::ProductApiTokenStore;
use {{ context.app_crate }}_bin::ProductClientGrantStore;
use {{ context.app_crate }}_bin::ProductConsentStore;
use {{ context.app_crate }}_bin::ProductPendingActionStore;
use {{ context.app_crate }}_bin::ProductSelectableObjects;
use {{ context.app_crate }}_domain::InternalUser;
use {{ context.app_crate }}_ports::RepositoryError;
use {{ context.app_crate }}_ports::UserRepository;
use {{ context.app_crate }}_postgres::PostgresUserRepository;

#[derive(Clone)]
pub enum TestUsers {
    InMemory(InMemoryUserRepository),
    Postgres(PostgresUserRepository),
    Failing(FailingUserRepository),
}

impl UserRepository for TestUsers {
    async fn resolve_subject(
        &self,
        subject: String,
        authenticated_at: Option<Timestamp>,
    ) -> Result<InternalUser, RepositoryError> {
        match self {
            Self::InMemory(users) => users.resolve_subject(subject, authenticated_at).await,
            Self::Postgres(users) => users.resolve_subject(subject, authenticated_at).await,
            Self::Failing(users) => users.resolve_subject(subject, authenticated_at).await,
        }
    }
}

impl GrantOwner for TestUsers {
    async fn owner_of(&self, principal: &Principal) -> Result<Option<Uuid>, GrantOwnerError> {
        match self {
            Self::InMemory(users) => users.owner_of(principal).await,
            Self::Postgres(users) => users.owner_of(principal).await,
            Self::Failing(users) => users.owner_of(principal).await,
        }
    }
}

impl ApiTokenAuditAccount for TestUsers {
    async fn subject_of(&self, owner_id: Uuid) -> Result<String, ApiTokenStoreError> {
        match self {
            Self::InMemory(users) => users.subject_of(owner_id).await,
            Self::Postgres(users) => users.subject_of(owner_id).await,
            Self::Failing(users) => users.subject_of(owner_id).await,
        }
    }
}

#[derive(Clone)]
pub enum TestAuditEvents {
    None(NoAuditEvents),
    Postgres(PostgresAuditEvents),
}

impl AuditEvents for TestAuditEvents {
    async fn record(&self, action: AuditAction<'_>, at: Timestamp) -> Result<(), AuditError> {
        match self {
            Self::None(audit) => audit.record(action, at).await,
            Self::Postgres(audit) => audit.record(action, at).await,
        }
    }
}

impl TransactionalAuditEvents for TestAuditEvents {
    async fn begin(&self, pool: &PgPool) -> Result<Transaction<'static, Postgres>, AuditError> {
        match self {
            Self::None(audit) => audit.begin(pool).await,
            Self::Postgres(audit) => audit.begin(pool).await,
        }
    }

    async fn record_in(
        &self,
        connection: &mut PgConnection,
        action: AuditAction<'_>,
        at: Timestamp,
    ) -> Result<(), AuditError> {
        match self {
            Self::None(audit) => audit.record_in(connection, action, at).await,
            Self::Postgres(audit) => audit.record_in(connection, action, at).await,
        }
    }
}

#[derive(Clone)]
pub enum TestConsent {
    InMemory(InMemoryConsentStore),
    Postgres(ProductConsentStore),
    Failing(FailingConsentStore),
}

impl ConsentStore for TestConsent {
    async fn record(
        &self,
        account: &str,
        changes: &[ConsentChange],
        at: Timestamp,
    ) -> Result<usize, ConsentError> {
        match self {
            Self::InMemory(store) => store.record(account, changes, at).await,
            Self::Postgres(store) => store.record(account, changes, at).await,
            Self::Failing(store) => store.record(account, changes, at).await,
        }
    }

    async fn history(&self, account: &str) -> Result<Vec<ConsentRecord>, ConsentError> {
        match self {
            Self::InMemory(store) => store.history(account).await,
            Self::Postgres(store) => store.history(account).await,
            Self::Failing(store) => store.history(account).await,
        }
    }
}

pub enum TestApiTokens {
    InMemory(InMemoryApiTokenStore),
    Postgres(ProductApiTokenStore),
}

impl ApiTokenStore for TestApiTokens {
    async fn create(&self, record: ApiTokenRecord) -> Result<ApiToken, ApiTokenStoreError> {
        match self {
            Self::InMemory(store) => store.create(record).await,
            Self::Postgres(store) => store.create(record).await,
        }
    }

    async fn find_by_hash(
        &self,
        secret_hash: &[u8],
    ) -> Result<Option<StoredApiToken>, ApiTokenStoreError> {
        match self {
            Self::InMemory(store) => store.find_by_hash(secret_hash).await,
            Self::Postgres(store) => store.find_by_hash(secret_hash).await,
        }
    }

    async fn touch_last_used(
        &self,
        token_id: Uuid,
        used_at: Timestamp,
    ) -> Result<(), ApiTokenStoreError> {
        match self {
            Self::InMemory(store) => store.touch_last_used(token_id, used_at).await,
            Self::Postgres(store) => store.touch_last_used(token_id, used_at).await,
        }
    }

    async fn revoke(
        &self,
        owner_id: Uuid,
        token_id: Uuid,
        revoked_at: Timestamp,
    ) -> Result<bool, ApiTokenStoreError> {
        match self {
            Self::InMemory(store) => store.revoke(owner_id, token_id, revoked_at).await,
            Self::Postgres(store) => store.revoke(owner_id, token_id, revoked_at).await,
        }
    }

    async fn list_for_owner(
        &self,
        owner_id: Uuid,
        now: Timestamp,
    ) -> Result<Vec<ApiToken>, ApiTokenStoreError> {
        match self {
            Self::InMemory(store) => store.list_for_owner(owner_id, now).await,
            Self::Postgres(store) => store.list_for_owner(owner_id, now).await,
        }
    }
}

pub enum TestClientGrants {
    InMemory(InMemoryClientGrantStore),
    Postgres(ProductClientGrantStore),
}

impl ClientGrantStore for TestClientGrants {
    async fn find_or_create(
        &self,
        first: NewClientGrant,
    ) -> Result<ClientGrant, ClientGrantStoreError> {
        match self {
            Self::InMemory(store) => store.find_or_create(first).await,
            Self::Postgres(store) => store.find_or_create(first).await,
        }
    }

    async fn touch_last_used(
        &self,
        owner_id: Uuid,
        grant_id: Uuid,
        used_at: Timestamp,
    ) -> Result<(), ClientGrantStoreError> {
        match self {
            Self::InMemory(store) => store.touch_last_used(owner_id, grant_id, used_at).await,
            Self::Postgres(store) => store.touch_last_used(owner_id, grant_id, used_at).await,
        }
    }

    async fn change(
        &self,
        owner_id: Uuid,
        grant_id: Uuid,
        change: ClientGrantChange,
        now: Timestamp,
    ) -> Result<Option<ClientGrant>, ClientGrantChangeError> {
        match self {
            Self::InMemory(store) => store.change(owner_id, grant_id, change, now).await,
            Self::Postgres(store) => store.change(owner_id, grant_id, change, now).await,
        }
    }

    async fn revoke(
        &self,
        owner_id: Uuid,
        grant_id: Uuid,
        revoked_at: Timestamp,
    ) -> Result<bool, ClientGrantStoreError> {
        match self {
            Self::InMemory(store) => store.revoke(owner_id, grant_id, revoked_at).await,
            Self::Postgres(store) => store.revoke(owner_id, grant_id, revoked_at).await,
        }
    }

    async fn reconnect(
        &self,
        owner_id: Uuid,
        grant_id: Uuid,
        replacement: ReplacementGrant,
    ) -> Result<Option<ClientGrant>, ClientGrantStoreError> {
        match self {
            Self::InMemory(store) => store.reconnect(owner_id, grant_id, replacement).await,
            Self::Postgres(store) => store.reconnect(owner_id, grant_id, replacement).await,
        }
    }

    async fn list_for_owner(
        &self,
        owner_id: Uuid,
        now: Timestamp,
    ) -> Result<Vec<ClientGrant>, ClientGrantStoreError> {
        match self {
            Self::InMemory(store) => store.list_for_owner(owner_id, now).await,
            Self::Postgres(store) => store.list_for_owner(owner_id, now).await,
        }
    }
}

pub enum TestSelectableObjects {
    InMemory(InMemorySelectableObjects),
    Postgres(ProductSelectableObjects),
}

impl SelectableObjects for TestSelectableObjects {
    async fn named(
        &self,
        owner_id: Uuid,
        object_type: &str,
        ids: &[Uuid],
    ) -> Result<Vec<SelectableObject>, SelectableObjectsError> {
        match self {
            Self::InMemory(objects) => objects.named(owner_id, object_type, ids).await,
            Self::Postgres(objects) => objects.named(owner_id, object_type, ids).await,
        }
    }

    async fn page(
        &self,
        owner_id: Uuid,
        object_type: &str,
        query: SelectableQuery<'_>,
    ) -> Result<SelectablePage, SelectableObjectsError> {
        match self {
            Self::InMemory(objects) => objects.page(owner_id, object_type, query).await,
            Self::Postgres(objects) => objects.page(owner_id, object_type, query).await,
        }
    }
}

type InMemoryActions =
    InMemoryPendingActionStore<fn(&PendingAction) -> Result<(), PendingActionError>>;

/// Pending actions in memory. An approval changes nothing but the action.
pub fn in_memory_actions() -> InMemoryActions {
    InMemoryPendingActionStore::new(|_| Ok(()))
}

pub enum TestPendingActions {
    InMemory(InMemoryActions),
    Postgres(Arc<ProductPendingActionStore>),
}

impl PendingActionStore for TestPendingActions {
    async fn ask(&self, action: NewPendingAction) -> Result<PendingAction, PendingActionError> {
        match self {
            Self::InMemory(store) => store.ask(action).await,
            Self::Postgres(store) => store.ask(action).await,
        }
    }

    async fn list_for_owner(
        &self,
        reader: &Caller,
        owner_id: Uuid,
    ) -> Result<Vec<PendingAction>, PendingActionError> {
        match self {
            Self::InMemory(store) => store.list_for_owner(reader, owner_id).await,
            Self::Postgres(store) => store.list_for_owner(reader, owner_id).await,
        }
    }

    async fn export_for_owner(
        &self,
        owner_id: Uuid,
    ) -> Result<Vec<PendingAction>, PendingActionError> {
        match self {
            Self::InMemory(store) => store.export_for_owner(owner_id).await,
            Self::Postgres(store) => store.export_for_owner(owner_id).await,
        }
    }

    async fn approve(
        &self,
        approver: &Caller,
        owner_id: Uuid,
        action_id: Uuid,
    ) -> Result<PendingAction, PendingActionError> {
        match self {
            Self::InMemory(store) => store.approve(approver, owner_id, action_id).await,
            Self::Postgres(store) => store.approve(approver, owner_id, action_id).await,
        }
    }

    async fn reject(
        &self,
        decider: &Caller,
        owner_id: Uuid,
        action_id: Uuid,
    ) -> Result<PendingAction, PendingActionError> {
        match self {
            Self::InMemory(store) => store.reject(decider, owner_id, action_id).await,
            Self::Postgres(store) => store.reject(decider, owner_id, action_id).await,
        }
    }
}

#[derive(Clone)]
pub enum TestActivityLog {
    InMemory(MemoryActivityLog),
    Postgres(PostgresActivityLog),
    /// Fails every call.
    Failing,
}

fn activity_outage() -> ActivityError {
    ActivityError::Store("the activity log is down".into())
}

impl ActivityLog for TestActivityLog {
    async fn record<A: ActivityAction>(
        &self,
        activity: NewActivity<A>,
        at: Timestamp,
    ) -> Result<(), ActivityError> {
        match self {
            Self::InMemory(log) => log.record(activity, at).await,
            Self::Postgres(log) => log.record(activity, at).await,
            Self::Failing => Err(activity_outage()),
        }
    }

    async fn list(
        &self,
        owner: FeedOwner,
        filter: &ActivityFilter,
        page: &PageParams,
    ) -> Result<Page<ActivityEntry>, ActivityError> {
        match self {
            Self::InMemory(log) => log.list(owner, filter, page).await,
            Self::Postgres(log) => log.list(owner, filter, page).await,
            Self::Failing => Err(activity_outage()),
        }
    }

    async fn forget(&self, owner: FeedOwner) -> Result<bool, ActivityError> {
        match self {
            Self::InMemory(log) => log.forget(owner).await,
            Self::Postgres(log) => log.forget(owner).await,
            Self::Failing => Err(activity_outage()),
        }
    }

    async fn delete_expired(
        &self,
        now: Timestamp,
        limit: NonZeroU32,
    ) -> Result<u64, ActivityError> {
        match self {
            Self::InMemory(log) => log.delete_expired(now, limit).await,
            Self::Postgres(log) => log.delete_expired(now, limit).await,
            Self::Failing => Err(activity_outage()),
        }
    }
}

#[derive(Clone)]
pub enum TestActivityLabels {
    /// Names nothing, so every entry of a feed shows its ids only.
    None,
    Postgres(ProductActivityLabels),
}

impl ActivityLabels for TestActivityLabels {
    async fn labels(&self, owner: Uuid, wanted: &WantedLabels) -> Result<LabelSet, ActivityError> {
        match self {
            Self::None => Ok(LabelSet::default()),
            Self::Postgres(labels) => labels.labels(owner, wanted).await,
        }
    }
}
