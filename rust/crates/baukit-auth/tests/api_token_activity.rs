use std::{collections::BTreeSet, ops::RangeInclusive, sync::Arc};

use baukit_auth::{
    ApiToken, ApiTokenRecord, ApiTokenService, ApiTokenStore, ApiTokenStoreError, StoredApiToken,
    hash_api_token,
};
use jiff::{SignedDuration, Timestamp};
use uuid::Uuid;

const SECRET: &str = "bk_0123456789abcdefghijABCDEFGHIJ01";
const OFFSETS: RangeInclusive<i64> = -5..=5;

struct OneToken(StoredApiToken);

impl ApiTokenStore for OneToken {
    async fn create(&self, _: ApiTokenRecord) -> Result<ApiToken, ApiTokenStoreError> {
        Err(ApiTokenStoreError::internal("read only"))
    }

    fn find_by_hash(
        &self,
        secret_hash: &[u8],
    ) -> impl Future<Output = Result<Option<StoredApiToken>, ApiTokenStoreError>> + Send {
        let found = (self.0.secret_hash == secret_hash).then(|| self.0.clone());
        async move { Ok(found) }
    }

    async fn touch_last_used(&self, _: Uuid, _: Timestamp) -> Result<(), ApiTokenStoreError> {
        Ok(())
    }

    async fn revoke(&self, _: Uuid, _: Uuid, _: Timestamp) -> Result<bool, ApiTokenStoreError> {
        Ok(false)
    }

    async fn list_for_owner(
        &self,
        _: Uuid,
        _: Timestamp,
    ) -> Result<Vec<ApiToken>, ApiTokenStoreError> {
        Ok(Vec::new())
    }
}

fn token(created: Timestamp, expires_in: Option<i64>, revoked_in: Option<i64>) -> ApiToken {
    let at = |seconds: i64| created + SignedDuration::from_secs(seconds);
    ApiToken {
        id: Uuid::nil(),
        owner_id: Uuid::nil(),
        name: "ci".to_owned(),
        display_prefix: "bk_0123".to_owned(),
        grants: BTreeSet::new(),
        ask_first: BTreeSet::new(),
        write_limit_per_day: None,
        spend_limit_per_day: None,
        resources: baukit_auth::access::ChosenObjects::default(),
        created_at: created,
        expires_at: expires_in.map(at),
        last_used_at: None,
        revoked_at: revoked_in.map(at),
    }
}

/// Seconds around the creation time, and no time at all.
fn optional_offsets() -> impl Iterator<Item = Option<i64>> {
    std::iter::once(None).chain(OFFSETS.map(Some))
}

/// P-06: `ApiToken::is_active_at` agrees with `ApiTokenService::verify_at` for every expiry,
/// revocation and current time within 5 seconds of the creation.
/// Guards: baukit_auth::api_token::ApiToken::is_active_at
/// Mutant: crates/baukit-auth/src/api_token.rs: `expires_at > now` -> `expires_at >= now`
#[tokio::test]
async fn is_active_at_matches_verify_at() {
    let created = Timestamp::from_second(1_800_000_000).expect("timestamp");
    for expires_in in optional_offsets() {
        for revoked_in in optional_offsets() {
            let token = token(created, expires_in, revoked_in);
            let service = ApiTokenService::new(Arc::new(OneToken(StoredApiToken {
                token: token.clone(),
                secret_hash: hash_api_token(SECRET),
            })));
            for now_offset in OFFSETS {
                let now = created + SignedDuration::from_secs(now_offset);
                let verified = service.verify_at(SECRET, now).await;
                assert_eq!(
                    token.is_active_at(now),
                    verified.is_ok(),
                    "expires {expires_in:?}, revoked {revoked_in:?}, now {now_offset}: {:?}",
                    verified.err()
                );
            }
        }
    }
}

#[test]
fn expiry_equal_to_now_is_inactive() {
    let created = Timestamp::from_second(1_800_000_000).expect("timestamp");
    assert!(!token(created, Some(0), None).is_active_at(created));
}
