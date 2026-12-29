use std::{
    cmp::Reverse,
    collections::{BTreeSet, HashMap},
    future::ready,
    sync::{Mutex, MutexGuard},
};

use baukit_auth::access::ChosenObjects;
use baukit_auth::client_grant::{
    ClientGrant, ClientGrantChange, ClientGrantChangeError, ClientGrantStore,
    ClientGrantStoreError, MAX_LISTED_CLIENT_GRANTS, NewClientGrant, ReplacementGrant,
};
use jiff::Timestamp;
use uuid::Uuid;

/// In-memory [`ClientGrantStore`] for tests that need the real grant service.
///
/// Like `PostgresClientGrantStore`, it keeps one current grant per client of an account, also after a
/// revoke or its expiry, and drops it from every answer once a reconnect replaced it.
///
/// ```
/// use std::sync::Arc;
///
/// use baukit_auth::{
///     Principal,
///     access::Permission,
///     client_grant::{ClientGrantError, ClientGrantService},
/// };
/// use baukit_test::InMemoryClientGrantStore;
/// use uuid::Uuid;
///
/// const NOTES_READ: Permission = Permission::new("notes:read");
///
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// let store = Arc::new(InMemoryClientGrantStore::new());
/// let grants = ClientGrantService::new(store, &[NOTES_READ])?;
/// let owner_id = Uuid::now_v7();
/// let assistant = Principal::new("alice")
///     .with_client("https://id.example", "assistant")
///     .with_scopes(["notes:read"]);
///
/// assert!(grants.caller(owner_id, &assistant).await?.may(NOTES_READ));
/// let grant_id = grants.list_for_owner(owner_id).await?[0].id;
/// grants.revoke(owner_id, grant_id).await?;
/// let refused = grants.caller(owner_id, &assistant).await;
/// assert!(matches!(refused, Err(ClientGrantError::Revoked)));
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Default)]
pub struct InMemoryClientGrantStore {
    state: Mutex<StoreState>,
}

#[derive(Debug, Default)]
struct StoreState {
    current: HashMap<Uuid, ClientGrant>,
    replaced: HashMap<Uuid, ClientGrant>,
    failure: Option<ClientGrantStoreError>,
}

impl InMemoryClientGrantStore {
    /// Creates an empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Makes every later operation fail.
    pub fn fail_with(&self, error: ClientGrantStoreError) {
        self.lock().failure = Some(error);
    }

    fn lock(&self) -> MutexGuard<'_, StoreState> {
        self.state.lock().unwrap_or_else(|poisoned| {
            self.state.clear_poison();
            poisoned.into_inner()
        })
    }

    fn answer<T, E: From<ClientGrantStoreError>>(
        &self,
        operation: impl FnOnce(&mut StoreState) -> Result<T, E>,
    ) -> Result<T, E> {
        let mut state = self.lock();
        match state.failure.clone() {
            Some(failure) => Err(failure.into()),
            None => operation(&mut state),
        }
    }
}

impl StoreState {
    fn owned(&mut self, owner_id: Uuid, grant_id: Uuid) -> Option<&mut ClientGrant> {
        self.current
            .get_mut(&grant_id)
            .filter(|grant| grant.owner_id == owner_id)
    }

    fn insert(&mut self, grant: ClientGrant) -> Result<ClientGrant, ClientGrantStoreError> {
        if self.current.contains_key(&grant.id) || self.replaced.contains_key(&grant.id) {
            return Err(ClientGrantStoreError::new(
                "duplicate key value violates unique constraint on client_grants",
            ));
        }
        self.current.insert(grant.id, grant.clone());
        Ok(grant)
    }

    fn reconnect(
        &mut self,
        owner_id: Uuid,
        grant_id: Uuid,
        replacement: ReplacementGrant,
    ) -> Result<Option<ClientGrant>, ClientGrantStoreError> {
        let Some(old) = self
            .owned(owner_id, grant_id)
            .filter(|grant| !grant.is_active_at(replacement.created_at))
            .map(|grant| grant.clone())
        else {
            return Ok(None);
        };
        let new = self.insert(ClientGrant {
            id: replacement.id,
            permissions: replacement.permissions,
            ask_first: BTreeSet::new(),
            resources: ChosenObjects::default(),
            created_at: replacement.created_at,
            expires_at: replacement.expires_at,
            last_used_at: None,
            revoked_at: None,
            ..old.clone()
        })?;
        self.current.remove(&old.id);
        self.replaced.insert(old.id, old);
        Ok(Some(new))
    }
}

impl ClientGrantStore for InMemoryClientGrantStore {
    fn find_or_create(
        &self,
        first: NewClientGrant,
    ) -> impl Future<Output = Result<ClientGrant, ClientGrantStoreError>> + Send {
        ready(self.answer(|state| {
            let known = state.current.values().find(|grant| {
                grant.owner_id == first.owner_id
                    && grant.issuer == first.issuer
                    && grant.client_id == first.client_id
            });
            if let Some(grant) = known {
                return Ok(grant.clone());
            }
            state.insert(ClientGrant {
                id: first.id,
                owner_id: first.owner_id,
                issuer: first.issuer,
                client_id: first.client_id,
                label: None,
                permissions: first.permissions,
                ask_first: BTreeSet::new(),
                write_limit_per_day: None,
                spend_limit_per_day: None,
                resources: ChosenObjects::default(),
                created_at: first.created_at,
                expires_at: first.expires_at,
                last_used_at: None,
                revoked_at: None,
            })
        }))
    }

    fn touch_last_used(
        &self,
        owner_id: Uuid,
        grant_id: Uuid,
        used_at: Timestamp,
    ) -> impl Future<Output = Result<(), ClientGrantStoreError>> + Send {
        ready(self.answer(|state| {
            if let Some(grant) = state.owned(owner_id, grant_id) {
                grant.last_used_at = grant.last_used_at.max(Some(used_at));
            }
            Ok(())
        }))
    }

    fn change(
        &self,
        owner_id: Uuid,
        grant_id: Uuid,
        change: ClientGrantChange,
        now: Timestamp,
    ) -> impl Future<Output = Result<Option<ClientGrant>, ClientGrantChangeError>> + Send {
        ready(self.answer(|state| {
            let active = state
                .owned(owner_id, grant_id)
                .filter(|grant| grant.is_active_at(now));
            let Some(grant) = active else {
                return Ok(None);
            };
            grant.resources = change.resources.applied_to(&grant.resources)?;
            grant.label = change.label;
            grant.ask_first = change.ask_first.applied_to(
                &change.permissions,
                &grant.permissions,
                &grant.ask_first,
            );
            grant.permissions = change.permissions;
            grant.write_limit_per_day = change
                .write_limit_per_day
                .applied_to(grant.write_limit_per_day);
            grant.spend_limit_per_day = change
                .spend_limit_per_day
                .applied_to(grant.spend_limit_per_day);
            grant.expires_at = change.expires_at;
            Ok(Some(grant.clone()))
        }))
    }

    fn revoke(
        &self,
        owner_id: Uuid,
        grant_id: Uuid,
        revoked_at: Timestamp,
    ) -> impl Future<Output = Result<bool, ClientGrantStoreError>> + Send {
        ready(self.answer(|state| {
            let unrevoked = state
                .owned(owner_id, grant_id)
                .filter(|grant| grant.revoked_at.is_none());
            Ok(unrevoked
                .map(|grant| grant.revoked_at = Some(revoked_at))
                .is_some())
        }))
    }

    fn reconnect(
        &self,
        owner_id: Uuid,
        grant_id: Uuid,
        replacement: ReplacementGrant,
    ) -> impl Future<Output = Result<Option<ClientGrant>, ClientGrantStoreError>> + Send {
        ready(self.answer(|state| state.reconnect(owner_id, grant_id, replacement)))
    }

    fn list_for_owner(
        &self,
        owner_id: Uuid,
        now: Timestamp,
    ) -> impl Future<Output = Result<Vec<ClientGrant>, ClientGrantStoreError>> + Send {
        ready(self.answer(|state| {
            let mut owned: Vec<_> = state
                .current
                .values()
                .filter(|grant| grant.owner_id == owner_id)
                .cloned()
                .collect();
            owned.sort_by_key(|grant| {
                Reverse((grant.is_active_at(now), grant.created_at, grant.id))
            });
            owned.truncate(MAX_LISTED_CLIENT_GRANTS);
            Ok(owned)
        }))
    }
}
