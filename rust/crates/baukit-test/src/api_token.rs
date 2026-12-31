use std::{
    cmp::Reverse,
    collections::HashMap,
    future::ready,
    num::NonZeroU32,
    sync::{Arc, Mutex},
};

use baukit_auth::{
    ApiToken, ApiTokenPolicyRejection, ApiTokenRecord, ApiTokenService, ApiTokenStore,
    ApiTokenStoreError, MAX_LISTED_API_TOKENS, StoredApiToken,
};
use jiff::Timestamp;
use uuid::Uuid;

/// In-memory [`ApiTokenStore`] for tests that need the real token service.
///
/// The store keeps the same invariants a product adapter must keep: it holds
/// only the SHA-256 digest, returns revoked and expired tokens so the service
/// decides the policy, and scopes revocation and listing to one owner. Like
/// `PostgresApiTokenStore`, it refuses a second token with a taken id or digest,
/// lists active tokens first and ties on `created_at` by descending id, and can cap active tokens per owner.
///
/// ```
/// use baukit_auth::{ApiTokenService, NewApiToken};
/// use baukit_test::InMemoryApiTokenStore;
/// use jiff::{SignedDuration, Timestamp};
/// use std::sync::Arc;
/// use uuid::Uuid;
///
/// # async fn example() -> Result<(), Box<dyn std::error::Error>> {
/// let store = Arc::new(InMemoryApiTokenStore::new());
/// let service = ApiTokenService::new(store.clone());
/// let owner_id = Uuid::now_v7();
/// let expires_at = Timestamp::now() + SignedDuration::from_hours(1);
///
/// let issued = service.issue(owner_id, NewApiToken::new("CI", ["builds:read"], expires_at)).await?;
/// assert_eq!(service.verify(&issued.secret).await?.owner_id, owner_id);
/// assert!(!store.stored_hashes().contains(&issued.secret.into_bytes()));
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Default)]
pub struct InMemoryApiTokenStore {
    state: Mutex<StoreState>,
    active_limit: Option<(NonZeroU32, ApiTokenPolicyRejection)>,
}

#[derive(Debug, Default)]
struct StoreState {
    tokens: HashMap<Uuid, ApiToken>,
    hashes: HashMap<Vec<u8>, Uuid>,
    failure: Option<ApiTokenStoreError>,
}

impl InMemoryApiTokenStore {
    /// Creates an empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a store and the service issuing into it.
    #[must_use]
    pub fn with_service() -> (Arc<Self>, ApiTokenService<Self>) {
        let store = Arc::new(Self::new());
        let service = ApiTokenService::new(Arc::<InMemoryApiTokenStore>::clone(&store));
        (store, service)
    }

    /// Rejects issuing when the owner already has `maximum` active tokens, as
    /// `PostgresApiTokenStore::with_active_token_limit` does.
    ///
    /// Active means unrevoked and unexpired at the new token's `created_at`.
    /// Over the limit, `create` returns `rejection` as
    /// [`ApiTokenStoreError::PolicyRejected`] and stores nothing.
    #[must_use]
    pub fn with_active_token_limit(
        mut self,
        maximum: NonZeroU32,
        rejection: ApiTokenPolicyRejection,
    ) -> Self {
        self.active_limit = Some((maximum, rejection));
        self
    }

    /// Makes every later operation fail with a typed store error.
    ///
    /// Use it to script either an internal failure or a safe policy rejection.
    pub fn fail_with(&self, error: ApiTokenStoreError) {
        self.lock().failure = Some(error);
    }

    /// Returns how many tokens the store currently holds.
    #[must_use]
    pub fn token_count(&self) -> usize {
        self.lock().tokens.len()
    }

    /// Returns every digest the store holds, so a test can assert that no
    /// stored byte sequence is the plaintext secret.
    #[must_use]
    pub fn stored_hashes(&self) -> Vec<Vec<u8>> {
        self.lock().hashes.keys().cloned().collect()
    }

    /// Returns one stored token by id.
    #[must_use]
    pub fn token(&self, token_id: Uuid) -> Option<ApiToken> {
        self.lock().tokens.get(&token_id).cloned()
    }

    /// Makes one stored token expire at `expires_at`, for a test in which a token expires between
    /// two requests.
    ///
    /// It only shortens a token's life: an earlier expiry and a revocation stay, and an unknown id
    /// adds no token.
    pub fn expire_at(&self, token_id: Uuid, expires_at: Timestamp) {
        if let Some(token) = self.lock().tokens.get_mut(&token_id) {
            token.expires_at = Some(
                token
                    .expires_at
                    .map_or(expires_at, |current| current.min(expires_at)),
            );
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, StoreState> {
        self.state.lock().unwrap_or_else(|poisoned| {
            self.state.clear_poison();
            poisoned.into_inner()
        })
    }
}

impl StoreState {
    fn active_count(&self, owner_id: Uuid, at: Timestamp) -> u32 {
        let active = self
            .tokens
            .values()
            .filter(|token| token.owner_id == owner_id && token.revoked_at.is_none())
            .filter(|token| token.expires_at.is_none_or(|expires_at| expires_at > at))
            .count();
        u32::try_from(active).unwrap_or(u32::MAX)
    }
}

impl ApiTokenStore for InMemoryApiTokenStore {
    fn create(
        &self,
        record: ApiTokenRecord,
    ) -> impl Future<Output = Result<ApiToken, ApiTokenStoreError>> + Send {
        let mut state = self.lock();
        if let Some(failure) = state.failure.clone() {
            return ready(Err(failure));
        }
        if let Some((maximum, rejection)) = &self.active_limit
            && state.active_count(record.owner_id, record.created_at) >= maximum.get()
        {
            return ready(Err(ApiTokenStoreError::PolicyRejected(rejection.clone())));
        }
        if state.tokens.contains_key(&record.id) || state.hashes.contains_key(&record.secret_hash) {
            return ready(Err(ApiTokenStoreError::internal(
                "duplicate key value violates unique constraint on api_tokens",
            )));
        }
        let token = ApiToken {
            id: record.id,
            owner_id: record.owner_id,
            name: record.name,
            display_prefix: record.display_prefix,
            grants: record.grants,
            ask_first: record.ask_first,
            write_limit_per_day: record.write_limit_per_day,
            spend_limit_per_day: record.spend_limit_per_day,
            resources: record.resources,
            created_at: record.created_at,
            expires_at: Some(record.expires_at),
            last_used_at: None,
            revoked_at: None,
        };
        state.hashes.insert(record.secret_hash, token.id);
        state.tokens.insert(token.id, token.clone());
        ready(Ok(token))
    }

    fn find_by_hash(
        &self,
        secret_hash: &[u8],
    ) -> impl Future<Output = Result<Option<StoredApiToken>, ApiTokenStoreError>> + Send {
        let state = self.lock();
        if let Some(failure) = state.failure.clone() {
            return ready(Err(failure));
        }
        let found = state
            .hashes
            .get(secret_hash)
            .and_then(|token_id| state.tokens.get(token_id))
            .cloned()
            .map(|token| StoredApiToken {
                token,
                secret_hash: secret_hash.to_vec(),
            });
        ready(Ok(found))
    }

    fn touch_last_used(
        &self,
        token_id: Uuid,
        used_at: Timestamp,
    ) -> impl Future<Output = Result<(), ApiTokenStoreError>> + Send {
        let mut state = self.lock();
        if let Some(failure) = state.failure.clone() {
            return ready(Err(failure));
        }
        if let Some(token) = state.tokens.get_mut(&token_id) {
            token.last_used_at = token.last_used_at.max(Some(used_at));
        }
        ready(Ok(()))
    }

    fn revoke(
        &self,
        owner_id: Uuid,
        token_id: Uuid,
        revoked_at: Timestamp,
    ) -> impl Future<Output = Result<bool, ApiTokenStoreError>> + Send {
        let mut state = self.lock();
        if let Some(failure) = state.failure.clone() {
            return ready(Err(failure));
        }
        let revoked = state
            .tokens
            .get_mut(&token_id)
            .filter(|token| token.owner_id == owner_id && token.revoked_at.is_none())
            .is_some_and(|token| {
                token.revoked_at = Some(revoked_at);
                true
            });
        ready(Ok(revoked))
    }

    fn list_for_owner(
        &self,
        owner_id: Uuid,
        now: Timestamp,
    ) -> impl Future<Output = Result<Vec<ApiToken>, ApiTokenStoreError>> + Send {
        let state = self.lock();
        if let Some(failure) = state.failure.clone() {
            return ready(Err(failure));
        }
        let mut owned: Vec<ApiToken> = state
            .tokens
            .values()
            .filter(|token| token.owner_id == owner_id)
            .cloned()
            .collect();
        owned.sort_by_key(|token| Reverse((token.is_active_at(now), token.created_at, token.id)));
        owned.truncate(MAX_LISTED_API_TOKENS);
        ready(Ok(owned))
    }
}

#[cfg(test)]
mod tests {
    use baukit_auth::{ApiTokenError, ApiTokenPolicyRejection, NewApiToken};
    use jiff::SignedDuration;

    use super::*;

    fn record(id: Uuid, owner_id: Uuid, hash: u8, created_at: Timestamp) -> ApiTokenRecord {
        ApiTokenRecord {
            id,
            owner_id,
            name: "CI".to_owned(),
            secret_hash: vec![hash; 32],
            display_prefix: "bk_".to_owned(),
            grants: std::collections::BTreeSet::new(),
            ask_first: std::collections::BTreeSet::new(),
            write_limit_per_day: None,
            spend_limit_per_day: None,
            resources: baukit_auth::access::ChosenObjects::default(),
            created_at,
            expires_at: created_at + jiff::SignedDuration::from_hours(1),
        }
    }

    #[tokio::test]
    async fn expire_at_only_shortens_the_life_of_a_stored_token() {
        let store = InMemoryApiTokenStore::new();
        let id = Uuid::now_v7();
        let created = Timestamp::UNIX_EPOCH;
        let expiry = created + jiff::SignedDuration::from_secs(60);
        store
            .create(record(id, Uuid::now_v7(), 1, created))
            .await
            .expect("token");

        store.expire_at(id, expiry);
        store.expire_at(id, expiry + jiff::SignedDuration::from_secs(60));
        store.expire_at(Uuid::now_v7(), expiry);

        assert_eq!(
            store.token(id).and_then(|token| token.expires_at),
            Some(expiry)
        );
        assert_eq!(store.token_count(), 1);
    }

    #[tokio::test]
    async fn list_keeps_an_active_token_that_is_older_than_a_full_page_of_revoked_ones() {
        let store = InMemoryApiTokenStore::new();
        let owner = Uuid::now_v7();
        let slots = u8::try_from(MAX_LISTED_API_TOKENS).expect("few tokens");
        for slot in 0..=slots {
            let at = Timestamp::UNIX_EPOCH + SignedDuration::from_secs(slot.into());
            store
                .create(record(Uuid::from_u128(slot.into()), owner, slot, at))
                .await
                .expect("distinct token");
            if slot > 0 {
                let revoked = store.revoke(owner, Uuid::from_u128(slot.into()), at).await;
                assert!(revoked.expect("revoke"));
            }
        }

        let listed = store
            .list_for_owner(owner, Timestamp::UNIX_EPOCH)
            .await
            .expect("list");

        assert_eq!(listed.len(), MAX_LISTED_API_TOKENS);
        assert_eq!(listed[0].id, Uuid::nil());
    }

    #[tokio::test]
    async fn list_breaks_created_at_ties_by_descending_id() {
        let store = InMemoryApiTokenStore::new();
        let owner = Uuid::now_v7();
        let at = Timestamp::UNIX_EPOCH;
        let ids: Vec<Uuid> = (1..=8_u128).map(Uuid::from_u128).collect();
        for (hash, id) in (0_u8..).zip(&ids) {
            store
                .create(record(*id, owner, hash, at))
                .await
                .expect("distinct token");
        }

        let listed: Vec<Uuid> = store
            .list_for_owner(owner, at)
            .await
            .expect("list")
            .iter()
            .map(|token| token.id)
            .collect();

        assert_eq!(listed, ids.into_iter().rev().collect::<Vec<_>>());
    }

    #[tokio::test]
    async fn duplicate_id_or_hash_fails_and_keeps_the_first_token() {
        let store = InMemoryApiTokenStore::new();
        let owner = Uuid::now_v7();
        let first = Uuid::now_v7();
        let at = Timestamp::UNIX_EPOCH;
        store
            .create(record(first, owner, 1, at))
            .await
            .expect("first token");

        let same_id = store.create(record(first, owner, 2, at)).await;
        let same_hash = store.create(record(Uuid::now_v7(), owner, 1, at)).await;

        assert!(matches!(same_id, Err(ApiTokenStoreError::Internal(_))));
        assert!(matches!(same_hash, Err(ApiTokenStoreError::Internal(_))));
        assert_eq!(store.token_count(), 1);
        let found = store.find_by_hash(&[1; 32]).await.expect("find");
        assert_eq!(found.map(|stored| stored.token.id), Some(first));
    }

    #[tokio::test]
    async fn active_token_limit_rejects_over_the_maximum_and_counts_only_active_tokens() {
        let rejection = ApiTokenPolicyRejection::new("api_tokens_active_limit").expect("code");
        let maximum = std::num::NonZeroU32::new(2).expect("two is not zero");
        let store =
            InMemoryApiTokenStore::new().with_active_token_limit(maximum, rejection.clone());
        let owner = Uuid::now_v7();
        let at = Timestamp::UNIX_EPOCH;
        let first = Uuid::now_v7();
        store
            .create(record(first, owner, 1, at))
            .await
            .expect("first");
        store
            .create(record(Uuid::now_v7(), owner, 2, at))
            .await
            .expect("second");

        let over = store.create(record(Uuid::now_v7(), owner, 3, at)).await;
        store
            .create(record(Uuid::now_v7(), Uuid::now_v7(), 4, at))
            .await
            .expect("another owner has its own limit");
        store.revoke(owner, first, at).await.expect("revoke");
        let after_revoke = store.create(record(Uuid::now_v7(), owner, 5, at)).await;

        assert!(matches!(
            over,
            Err(ApiTokenStoreError::PolicyRejected(actual)) if actual == rejection
        ));
        assert!(after_revoke.is_ok());
        assert_eq!(store.token_count(), 4);
    }

    #[tokio::test]
    async fn store_scripts_internal_failures() {
        let (store, service) = InMemoryApiTokenStore::with_service();
        store.fail_with(ApiTokenStoreError::internal(
            "SELECT token_hash FROM api_tokens failed",
        ));

        let error = service
            .list_for_owner(Uuid::now_v7())
            .await
            .expect_err("scripted operation must fail");

        assert_eq!(error.to_string(), "API token storage failed");
        assert!(matches!(error, ApiTokenError::Storage(_)));
    }

    #[tokio::test]
    async fn store_scripts_policy_rejections() {
        let (store, service) = InMemoryApiTokenStore::with_service();
        let rejection = ApiTokenPolicyRejection::new("api_tokens_active_limit_exceeded")
            .expect("valid code")
            .with_detail("maximum", 10)
            .expect("valid detail");
        store.fail_with(ApiTokenStoreError::PolicyRejected(rejection.clone()));

        let error = service
            .issue(
                Uuid::now_v7(),
                NewApiToken::new(
                    "Over limit",
                    ["records:read"],
                    Timestamp::now() + jiff::SignedDuration::from_hours(1),
                ),
            )
            .await
            .expect_err("scripted operation must fail");

        assert!(matches!(
            error,
            ApiTokenError::PolicyRejected(actual) if actual == rejection
        ));
    }
}
