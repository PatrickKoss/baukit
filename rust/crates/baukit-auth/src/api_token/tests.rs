use jiff::SignedDuration;
use std::{collections::HashMap, sync::Mutex};

use super::*;
use crate::access::MAX_PERMISSION_LENGTH;
use crate::{AuthState, IdentityVerifier, Principal, VerificationError, establish_principal};

#[derive(Default)]
pub(super) struct MemoryStore {
    tokens: Mutex<HashMap<Uuid, ApiToken>>,
    hashes: Mutex<HashMap<Vec<u8>, Uuid>>,
    touched: Mutex<Vec<(Uuid, Timestamp)>>,
    failure: Mutex<Option<ApiTokenStoreError>>,
    touch_failure: Mutex<Option<ApiTokenStoreError>>,
}

impl ApiTokenStore for MemoryStore {
    fn create(
        &self,
        record: ApiTokenRecord,
    ) -> impl Future<Output = Result<ApiToken, ApiTokenStoreError>> + Send {
        if let Some(error) = self.failure.lock().expect("failure lock").clone() {
            return std::future::ready(Err(error));
        }
        let token = ApiToken {
            id: record.id,
            owner_id: record.owner_id,
            name: record.name,
            display_prefix: record.display_prefix,
            grants: record.grants,
            ask_first: record.ask_first.clone(),
            write_limit_per_day: record.write_limit_per_day,
            spend_limit_per_day: record.spend_limit_per_day,
            created_at: record.created_at,
            expires_at: Some(record.expires_at),
            last_used_at: None,
            revoked_at: None,
        };
        self.hashes
            .lock()
            .expect("hash lock")
            .insert(record.secret_hash, token.id);
        self.tokens
            .lock()
            .expect("token lock")
            .insert(token.id, token.clone());
        std::future::ready(Ok(token))
    }

    fn find_by_hash(
        &self,
        secret_hash: &[u8],
    ) -> impl Future<Output = Result<Option<StoredApiToken>, ApiTokenStoreError>> + Send {
        if let Some(error) = self.failure.lock().expect("failure lock").clone() {
            return std::future::ready(Err(error));
        }
        let found = self
            .hashes
            .lock()
            .expect("hash lock")
            .get(secret_hash)
            .and_then(|id| self.tokens.lock().expect("token lock").get(id).cloned())
            .map(|token| StoredApiToken {
                token,
                secret_hash: secret_hash.to_vec(),
            });
        std::future::ready(Ok(found))
    }

    fn touch_last_used(
        &self,
        token_id: Uuid,
        used_at: Timestamp,
    ) -> impl Future<Output = Result<(), ApiTokenStoreError>> + Send {
        if let Some(error) = self
            .touch_failure
            .lock()
            .expect("touch failure lock")
            .clone()
            .or_else(|| self.failure.lock().expect("failure lock").clone())
        {
            return std::future::ready(Err(error));
        }
        self.touched
            .lock()
            .expect("touched lock")
            .push((token_id, used_at));
        if let Some(token) = self.tokens.lock().expect("token lock").get_mut(&token_id) {
            token.last_used_at = Some(used_at);
        }
        std::future::ready(Ok(()))
    }

    fn revoke(
        &self,
        owner_id: Uuid,
        token_id: Uuid,
        revoked_at: Timestamp,
    ) -> impl Future<Output = Result<bool, ApiTokenStoreError>> + Send {
        if let Some(error) = self.failure.lock().expect("failure lock").clone() {
            return std::future::ready(Err(error));
        }
        let mut tokens = self.tokens.lock().expect("token lock");
        let revoked = tokens
            .get_mut(&token_id)
            .filter(|token| token.owner_id == owner_id && token.revoked_at.is_none())
            .is_some_and(|token| {
                token.revoked_at = Some(revoked_at);
                true
            });
        std::future::ready(Ok(revoked))
    }

    fn list_for_owner(
        &self,
        owner_id: Uuid,
        now: Timestamp,
    ) -> impl Future<Output = Result<Vec<ApiToken>, ApiTokenStoreError>> + Send {
        if let Some(error) = self.failure.lock().expect("failure lock").clone() {
            return std::future::ready(Err(error));
        }
        let mut owned: Vec<ApiToken> = self
            .tokens
            .lock()
            .expect("token lock")
            .values()
            .filter(|token| token.owner_id == owner_id)
            .cloned()
            .collect();
        owned.sort_by_key(|token| std::cmp::Reverse((token.is_active_at(now), token.created_at)));
        std::future::ready(Ok(owned))
    }
}

fn instant() -> Timestamp {
    jiff::tz::TimeZone::UTC
        .to_timestamp(jiff::civil::datetime(2026, 8, 22, 12, 0, 0, 0))
        .expect("valid test instant")
}

fn request(name: &str) -> NewApiToken {
    let expires_at = instant() + SignedDuration::from_hours(24);
    NewApiToken::new(name, ["records:read"], expires_at)
}

fn current_request(name: &str) -> NewApiToken {
    let expires_at = Timestamp::now() + SignedDuration::from_hours(1);
    NewApiToken::new(name, ["records:read"], expires_at)
}

fn service() -> (Arc<MemoryStore>, ApiTokenService<MemoryStore>) {
    let store = Arc::new(MemoryStore::default());
    let service = ApiTokenService::new(Arc::<MemoryStore>::clone(&store));
    (store, service)
}

#[test]
fn policy_rejections_accept_only_bounded_identifiers() {
    let rejection = ApiTokenPolicyRejection::new("api_tokens_active_limit_exceeded")
        .expect("valid code")
        .with_detail("maximum", 10)
        .expect("valid detail");
    assert_eq!(rejection.code(), "api_tokens_active_limit_exceeded");
    assert_eq!(rejection.detail("maximum"), Some(10));
    assert_eq!(rejection.details().len(), 1);

    for code in [
        "",
        "_leading",
        "trailing_",
        "double__separator",
        "Uppercase",
        "sql error: SELECT secret_hash",
    ] {
        assert_eq!(
            ApiTokenPolicyRejection::new(code),
            Err(ApiTokenPolicyRejectionError::InvalidCode)
        );
    }
    assert_eq!(
        ApiTokenPolicyRejection::new("a".repeat(MAX_POLICY_CODE_LENGTH + 1)),
        Err(ApiTokenPolicyRejectionError::InvalidCode)
    );

    let mut full = ApiTokenPolicyRejection::new("limit_exceeded").expect("valid code");
    for index in 0..MAX_POLICY_DETAIL_COUNT {
        full = full
            .with_detail(
                format!("detail{index}"),
                u32::try_from(index).expect("detail index fits u32"),
            )
            .expect("detail within limit");
    }
    assert_eq!(
        full.with_detail("oneTooMany", 9),
        Err(ApiTokenPolicyRejectionError::TooManyDetails)
    );
}

#[test]
fn policy_detail_names_are_camel_case() {
    let rejection = ApiTokenPolicyRejection::new("limit_exceeded").expect("valid code");
    rejection
        .clone()
        .with_detail("activeCount", 3)
        .expect("camelCase detail name");

    for name in ["", "active_count", "ActiveCount", "1count", "active-count"] {
        assert_eq!(
            rejection.clone().with_detail(name, 1),
            Err(ApiTokenPolicyRejectionError::InvalidDetailName),
            "{name}"
        );
    }
    assert_eq!(
        rejection.with_detail("a".repeat(MAX_POLICY_DETAIL_NAME_LENGTH + 1), 1),
        Err(ApiTokenPolicyRejectionError::InvalidDetailName)
    );
}

#[tokio::test]
async fn structured_active_token_limit_reaches_the_service_caller() {
    let (store, service) = service();
    let rejection = ApiTokenPolicyRejection::new("api_tokens_active_limit_exceeded")
        .expect("valid code")
        .with_detail("maximum", 10)
        .expect("valid detail");
    *store.failure.lock().expect("failure lock") =
        Some(ApiTokenStoreError::PolicyRejected(rejection.clone()));

    let error = service
        .issue_at(Uuid::now_v7(), request("Over limit"), instant())
        .await
        .expect_err("policy must reject creation");

    assert!(matches!(
        error,
        ApiTokenError::PolicyRejected(actual) if actual == rejection
    ));
}

#[tokio::test]
async fn internal_store_detail_is_absent_from_public_error_text() {
    use axum::{body::to_bytes, http::StatusCode, response::IntoResponse as _};

    let (store, service) = service();
    let private_detail =
        "duplicate key value violates api_tokens_token_hash_key: secret_hash=abc123";
    *store.failure.lock().expect("failure lock") =
        Some(ApiTokenStoreError::internal(private_detail));

    let error = service
        .list_for_owner(Uuid::now_v7())
        .await
        .expect_err("store must fail");

    assert_eq!(error.to_string(), "API token storage failed");
    assert!(!error.to_string().contains(private_detail));
    assert!(matches!(
        &error,
        ApiTokenError::Storage(ApiTokenStoreError::Internal(detail))
            if detail.to_string() == private_detail
    ));

    let response = baukit_http::ApiError::internal(error).into_response();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read response body");
    assert!(!String::from_utf8_lossy(&body).contains(private_detail));
}

#[test]
fn generated_secrets_use_a_custom_marker_and_a_base62_body() {
    let format = ApiTokenFormat::new("bvAgent_").expect("custom marker");
    let generated = format.generate_secret().expect("generate secret");

    assert!(format.is_well_formed(generated.secret()));
    assert!(format.claims_format(generated.secret()));
    assert!(!ApiTokenFormat::default().claims_format(generated.secret()));
    assert_eq!(
        generated.secret().len(),
        format.marker().len() + SECRET_LENGTH
    );
}

#[tokio::test]
async fn generated_metadata_matches_the_hash_and_prefix_stored_by_issue() {
    for format in [
        ApiTokenFormat::default(),
        ApiTokenFormat::new("bvAgent_").expect("custom marker"),
    ] {
        let generated = format.generate_secret().expect("generate secret");
        let prefix_length = format.marker().len() + DISPLAY_PREFIX_LENGTH;
        assert_eq!(generated.secret_hash(), hash_api_token(generated.secret()));
        assert_eq!(
            generated.display_prefix(),
            &generated.secret()[..prefix_length]
        );
        assert!(generated.display_prefix().len() < generated.secret().len());

        let store = Arc::new(MemoryStore::default());
        let service = ApiTokenService::with_format(Arc::<MemoryStore>::clone(&store), format);
        let issued = service
            .issue(Uuid::now_v7(), current_request("Agent"))
            .await
            .expect("issue token");
        assert_eq!(issued.token.display_prefix, issued.secret[..prefix_length]);
        assert_eq!(
            issued.token.display_prefix.len(),
            generated.display_prefix().len()
        );
        assert_eq!(
            store
                .hashes
                .lock()
                .expect("hash lock")
                .get(&hash_api_token(&issued.secret)),
            Some(&issued.token.id)
        );
        assert_eq!(
            store
                .tokens
                .lock()
                .expect("token lock")
                .get(&issued.token.id),
            Some(&issued.token)
        );
    }
}

#[test]
fn two_generated_secrets_differ() {
    let format = ApiTokenFormat::default();
    let first = format.generate_secret().expect("generate first secret");
    let second = format.generate_secret().expect("generate second secret");

    assert_ne!(first.secret(), second.secret());
}

#[test]
fn generated_secret_debug_redacts_the_secret_and_hash() {
    let generated = ApiTokenFormat::default()
        .generate_secret()
        .expect("generate secret");
    let debug = format!("{generated:?}");
    let hash_hex: String = generated
        .secret_hash()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();

    assert!(!debug.contains(generated.secret()));
    assert!(!debug.contains(&hash_hex));
    assert!(!debug.contains(&hash_hex.to_ascii_uppercase()));
    assert!(!debug.contains(&format!("{:?}", generated.secret_hash())));
    assert!(!debug.contains(&format!("{:02x?}", generated.secret_hash())));
    assert!(debug.contains("secret: \"[REDACTED]\""));
    assert!(debug.contains("secret_hash: \"[REDACTED]\""));
}

#[test]
fn into_secret_preserves_the_generated_secret() {
    let generated = ApiTokenFormat::default()
        .generate_secret()
        .expect("generate secret");
    let expected_secret = generated.secret().to_owned();
    let expected_hash = generated.secret_hash().to_vec();

    let secret = generated.into_secret();

    assert_eq!(secret, expected_secret);
    assert_eq!(hash_api_token(&secret), expected_hash);
}

#[tokio::test]
async fn issued_secrets_use_the_marker_and_a_base62_body() {
    let (_store, service) = service();
    let issued = service
        .issue_at(Uuid::now_v7(), request("Automation"), instant())
        .await
        .expect("issue token");

    assert!(issued.secret.starts_with(DEFAULT_API_TOKEN_MARKER));
    assert_eq!(
        issued.secret.len(),
        DEFAULT_API_TOKEN_MARKER.len() + SECRET_LENGTH
    );
    assert!(
        issued.secret[DEFAULT_API_TOKEN_MARKER.len()..]
            .bytes()
            .all(|byte| BASE62.contains(&byte))
    );
    assert!(service.format().is_well_formed(&issued.secret));
}

#[tokio::test]
async fn two_issued_secrets_never_repeat() {
    let (_store, service) = service();
    let owner_id = Uuid::now_v7();
    let first = service
        .issue_at(owner_id, request("First"), instant())
        .await
        .expect("issue first");
    let second = service
        .issue_at(owner_id, request("Second"), instant())
        .await
        .expect("issue second");

    assert_ne!(first.secret, second.secret);
}

#[tokio::test]
async fn grants_reach_the_store_and_the_verified_principal() {
    let (_store, service) = service();
    let issued = service
        .issue_at(
            Uuid::now_v7(),
            NewApiToken {
                grants: BTreeSet::from(["records:read".to_owned(), "records:write".to_owned()]),
                ..request("Scoped")
            },
            instant(),
        )
        .await
        .expect("issue token");
    let expected = BTreeSet::from(["records:read".to_owned(), "records:write".to_owned()]);
    assert_eq!(issued.token.grants, expected);

    let verified = service
        .verify_at(&issued.secret, instant())
        .await
        .expect("verify token");
    let principal = Principal::from_api_token(verified.owner_id.to_string(), verified);
    assert_eq!(principal.grants(), Some(&expected));
    assert_eq!(principal.authenticated_at(), Some(instant()));
    assert!(principal.scopes().is_empty());

    let resolved = Principal::from_api_token(
        "oidc-subject",
        principal.api_token().cloned().expect("token"),
    );
    assert_eq!(resolved.subject(), "oidc-subject");
    assert_eq!(resolved.grants(), Some(&expected));
    assert_eq!(resolved.authenticated_at(), Some(instant()));
}

#[tokio::test]
async fn missing_malformed_or_excess_permissions_are_rejected_before_storage() {
    let (store, service) = service();
    let permissions = |count| {
        (0..count)
            .map(|index| format!("grant_{index}:read"))
            .collect()
    };
    let refused: [BTreeSet<String>; 8] = [
        BTreeSet::new(),
        BTreeSet::from([String::new()]),
        BTreeSet::from(["records".to_owned()]),
        BTreeSet::from(["records read".to_owned()]),
        BTreeSet::from(["records:everything".to_owned()]),
        BTreeSet::from(["records:read".to_owned(), "récords:read".to_owned()]),
        BTreeSet::from([format!("{}:read", "g".repeat(MAX_PERMISSION_LENGTH))]),
        permissions(MAX_API_TOKEN_GRANTS + 1),
    ];
    for grants in refused {
        let request = NewApiToken {
            grants,
            ..request("Refused")
        };
        let error = service
            .issue_at(Uuid::now_v7(), request, instant())
            .await
            .expect_err("grants must be rejected");
        assert!(matches!(error, ApiTokenError::InvalidGrants));
    }
    assert!(store.tokens.lock().expect("token lock").is_empty());

    let largest = NewApiToken {
        grants: permissions(MAX_API_TOKEN_GRANTS),
        ..request("Boundary")
    };
    service
        .issue_at(Uuid::now_v7(), largest, instant())
        .await
        .expect("the maximum grant count is accepted");
}

#[tokio::test]
async fn the_store_only_ever_sees_a_hash_and_a_strict_prefix() {
    let (store, service) = service();
    let issued = service
        .issue_at(Uuid::now_v7(), request("Automation"), instant())
        .await
        .expect("issue token");

    let hashes = store.hashes.lock().expect("hash lock");
    let stored_hash = hashes.keys().next().expect("stored hash");
    assert_eq!(stored_hash, &hash_api_token(&issued.secret));
    assert_eq!(stored_hash.len(), 32);
    assert_ne!(stored_hash.as_slice(), issued.secret.as_bytes());
    assert!(!String::from_utf8_lossy(stored_hash).contains(&issued.secret));

    assert!(issued.secret.starts_with(&issued.token.display_prefix));
    assert!(issued.token.display_prefix.len() < issued.secret.len());
    assert_eq!(
        issued.token.display_prefix.len(),
        DEFAULT_API_TOKEN_MARKER.len() + DISPLAY_PREFIX_LENGTH
    );
}

#[tokio::test]
async fn verification_accepts_the_issued_secret_and_records_the_use() {
    let (store, service) = service();
    let owner_id = Uuid::now_v7();
    let issued = service
        .issue_at(owner_id, request("Automation"), instant())
        .await
        .expect("issue token");

    let verified = service
        .verify_at(&issued.secret, instant())
        .await
        .expect("verify token");

    assert_eq!(verified.owner_id, owner_id);
    assert_eq!(verified.id, issued.token.id);
    assert_eq!(
        store.touched.lock().expect("touched lock").as_slice(),
        [(issued.token.id, instant())]
    );
}

#[tokio::test]
async fn malformed_unknown_and_unmarked_credentials_are_invalid() {
    let (store, service) = service();
    let issued = service
        .issue_at(Uuid::now_v7(), request("Automation"), instant())
        .await
        .expect("issue token");
    let mut wrong = issued.secret.clone();
    wrong.pop();
    wrong.push(if issued.secret.ends_with('a') {
        'b'
    } else {
        'a'
    });

    for candidate in [
        wrong.as_str(),
        "bk_short",
        "bk_+++++++++++++++++++++++++++++++",
        "eyJhbGciOiJIUzI1NiJ9.e30.signature",
        "",
    ] {
        assert!(matches!(
            service.verify_at(candidate, instant()).await,
            Err(ApiTokenError::Invalid)
        ));
    }
    assert!(store.touched.lock().expect("touched lock").is_empty());
}

#[tokio::test]
async fn expired_tokens_report_expiry_without_recording_a_use() {
    let (store, service) = service();
    let issued = service
        .issue_at(
            Uuid::now_v7(),
            NewApiToken {
                expires_at: instant() + SignedDuration::from_mins(1),
                ..request("Automation")
            },
            instant(),
        )
        .await
        .expect("issue token");

    assert!(matches!(
        service
            .verify_at(&issued.secret, instant() + SignedDuration::from_mins(2))
            .await,
        Err(ApiTokenError::Expired)
    ));
    assert!(store.touched.lock().expect("touched lock").is_empty());
    assert!(
        !issued
            .token
            .is_active_at(instant() + SignedDuration::from_mins(2))
    );
}

#[tokio::test]
async fn revoked_tokens_stop_verifying() {
    let (_store, service) = service();
    let owner_id = Uuid::now_v7();
    let issued = service
        .issue_at(owner_id, request("Automation"), instant())
        .await
        .expect("issue token");

    service
        .revoke_at(owner_id, issued.token.id, instant())
        .await
        .expect("revoke token");

    assert!(matches!(
        service.verify_at(&issued.secret, instant()).await,
        Err(ApiTokenError::Invalid)
    ));
}

#[tokio::test]
async fn revoking_someone_elses_token_is_indistinguishable_from_a_missing_one() {
    let (_store, service) = service();
    let issued = service
        .issue_at(Uuid::now_v7(), request("Automation"), instant())
        .await
        .expect("issue token");

    assert!(matches!(
        service
            .revoke_at(Uuid::now_v7(), issued.token.id, instant())
            .await,
        Err(ApiTokenError::NotFound)
    ));
    assert!(matches!(
        service
            .revoke_at(issued.token.owner_id, Uuid::now_v7(), instant())
            .await,
        Err(ApiTokenError::NotFound)
    ));
}

#[tokio::test]
async fn listing_returns_only_the_owners_tokens_without_secrets() {
    let (_store, service) = service();
    let owner_id = Uuid::now_v7();
    service
        .issue_at(owner_id, request("Mine"), instant())
        .await
        .expect("issue owned token");
    service
        .issue_at(Uuid::now_v7(), request("Theirs"), instant())
        .await
        .expect("issue other token");

    let listed = service.list_for_owner(owner_id).await.expect("list tokens");

    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, "Mine");
    assert!(listed[0].is_active_at(instant()));
}

#[tokio::test]
async fn names_and_expiries_are_validated_before_anything_is_stored() {
    let (store, service) = service();
    let owner_id = Uuid::now_v7();

    assert!(matches!(
        service.issue_at(owner_id, request("   "), instant()).await,
        Err(ApiTokenError::InvalidName)
    ));
    assert!(matches!(
        service
            .issue_at(owner_id, request(&"n".repeat(101)), instant())
            .await,
        Err(ApiTokenError::InvalidName)
    ));
    assert!(matches!(
        service.issue_at(owner_id, request("a\0b"), instant()).await,
        Err(ApiTokenError::InvalidName)
    ));
    let latest = instant() + MAX_API_TOKEN_LIFETIME;
    for expires_at in [instant(), latest + SignedDuration::from_secs(1)] {
        let request = NewApiToken {
            expires_at,
            ..request("Refused")
        };
        assert!(matches!(
            service.issue_at(owner_id, request, instant()).await,
            Err(ApiTokenError::InvalidExpiry)
        ));
    }
    assert!(store.tokens.lock().expect("token lock").is_empty());

    let longest = NewApiToken {
        expires_at: latest,
        ..request("Longest")
    };
    let issued = service
        .issue_at(owner_id, longest, instant())
        .await
        .expect("a year is the longest lifetime");
    assert_eq!(issued.token.expires_at, Some(latest));
}

#[test]
fn markers_must_be_alphanumeric_and_end_in_an_underscore() {
    assert_eq!(
        ApiTokenFormat::new("acme_").expect("valid marker").marker(),
        "acme_"
    );
    assert!(matches!(
        ApiTokenFormat::new("acme"),
        Err(ApiTokenFormatError::MissingSeparator)
    ));
    assert!(matches!(
        ApiTokenFormat::new("_"),
        Err(ApiTokenFormatError::InvalidMarker)
    ));
    assert!(matches!(
        ApiTokenFormat::new("ac me_"),
        Err(ApiTokenFormatError::InvalidMarker)
    ));
}

#[tokio::test]
async fn a_custom_marker_is_carried_into_issued_secrets() {
    let store = Arc::new(MemoryStore::default());
    let service =
        ApiTokenService::with_format(store, ApiTokenFormat::new("acme_").expect("valid marker"));

    let issued = service
        .issue_at(Uuid::now_v7(), request("Automation"), instant())
        .await
        .expect("issue token");

    assert!(issued.secret.starts_with("acme_"));
    assert!(!service.format().claims_format("bk_something"));
    assert!(service.format().claims_format(&issued.secret));
}

#[tokio::test]
async fn a_store_returning_a_mismatched_hash_does_not_authenticate() {
    struct WrongHashStore;

    impl ApiTokenStore for WrongHashStore {
        async fn create(&self, _record: ApiTokenRecord) -> Result<ApiToken, ApiTokenStoreError> {
            unreachable!("not used")
        }

        fn find_by_hash(
            &self,
            _secret_hash: &[u8],
        ) -> impl Future<Output = Result<Option<StoredApiToken>, ApiTokenStoreError>> + Send
        {
            std::future::ready(Ok(Some(StoredApiToken {
                token: ApiToken {
                    id: Uuid::now_v7(),
                    owner_id: Uuid::now_v7(),
                    name: "Mismatched".to_owned(),
                    display_prefix: "bk_012345".to_owned(),
                    grants: BTreeSet::new(),
                    ask_first: BTreeSet::new(),
                    write_limit_per_day: None,
                    spend_limit_per_day: None,
                    created_at: instant(),
                    expires_at: None,
                    last_used_at: None,
                    revoked_at: None,
                },
                secret_hash: vec![0_u8; 32],
            })))
        }

        async fn touch_last_used(
            &self,
            _token_id: Uuid,
            _used_at: Timestamp,
        ) -> Result<(), ApiTokenStoreError> {
            unreachable!("not used")
        }

        async fn revoke(
            &self,
            _owner_id: Uuid,
            _token_id: Uuid,
            _revoked_at: Timestamp,
        ) -> Result<bool, ApiTokenStoreError> {
            unreachable!("not used")
        }

        async fn list_for_owner(
            &self,
            _owner_id: Uuid,
            _now: Timestamp,
        ) -> Result<Vec<ApiToken>, ApiTokenStoreError> {
            unreachable!("not used")
        }
    }

    let service = ApiTokenService::new(Arc::new(WrongHashStore));

    assert!(matches!(
        service
            .verify_at("bk_0123456789ABCDEFGHIJKLMNOPQRSTUV", instant())
            .await,
        Err(ApiTokenError::Invalid)
    ));
}

#[derive(Default)]
struct RecordingFallback {
    seen: Mutex<Vec<String>>,
}

impl IdentityVerifier for RecordingFallback {
    fn verify(
        &self,
        token: &str,
    ) -> impl Future<Output = Result<Principal, VerificationError>> + Send {
        self.seen.lock().expect("seen lock").push(token.to_owned());
        std::future::ready(Ok(Principal::new("oidc-subject")))
    }
}

#[test]
fn preparation_validates_without_writing_and_uses_the_service_format() {
    let store = Arc::new(MemoryStore::default());
    let service = ApiTokenService::with_format(
        Arc::<MemoryStore>::clone(&store),
        ApiTokenFormat::new("custom_").expect("format"),
    );
    let owner_id = Uuid::now_v7();
    let expires_at = instant() + SignedDuration::from_hours(1);
    let (prepared, generated) = service
        .prepare_at(
            owner_id,
            NewApiToken::new(
                format!("  {}  ", "é".repeat(MAX_API_TOKEN_NAME_LENGTH)),
                ["records:read"],
                expires_at,
            ),
            instant(),
        )
        .expect("prepare token");
    let record = prepared.record();
    assert_eq!(record.owner_id, owner_id);
    assert_eq!(record.name.chars().count(), MAX_API_TOKEN_NAME_LENGTH);
    assert_eq!(record.created_at, instant());
    assert_eq!(record.expires_at, expires_at);
    assert_eq!(record.grants, BTreeSet::from(["records:read".to_owned()]));
    assert_eq!(record.secret_hash, hash_api_token(generated.secret()));
    assert_eq!(record.display_prefix, generated.display_prefix());
    assert!(service.format().is_well_formed(generated.secret()));
    assert!(store.tokens.lock().expect("token lock").is_empty());
    for request in [
        request("   "),
        request(&"é".repeat(MAX_API_TOKEN_NAME_LENGTH + 1)),
    ] {
        assert!(matches!(
            service.prepare_at(owner_id, request, instant()),
            Err(ApiTokenError::InvalidName)
        ));
    }
    assert!(matches!(
        service.prepare_at(
            owner_id,
            NewApiToken::new("Expired", ["records:read"], instant()),
            instant()
        ),
        Err(ApiTokenError::InvalidExpiry)
    ));
    assert!(matches!(
        service.prepare_at(
            owner_id,
            NewApiToken {
                grants: BTreeSet::from(["records read".to_owned()]),
                ..request("Bad grants")
            },
            instant()
        ),
        Err(ApiTokenError::InvalidGrants)
    ));
    let (current, _) = service
        .prepare(owner_id, current_request("Current"))
        .expect("prepare now");
    assert!(current.record().created_at <= Timestamp::now());
    assert_eq!(prepared.clone().into_record(), *record);
}

#[tokio::test]
async fn store_failures_during_lookup_or_touch_never_fall_through() {
    #[derive(Clone)]
    struct Captured(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Captured {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("capture lock").write(bytes)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    for fail_on_touch in [false, true] {
        let (store, service) = service();
        let issued = service
            .issue(Uuid::now_v7(), current_request("Automation"))
            .await
            .expect("issue token");
        let failure = if fail_on_touch {
            &store.touch_failure
        } else {
            &store.failure
        };
        *failure.lock().expect("failure lock") = Some(ApiTokenStoreError::internal(format!(
            "database failure with private material {}",
            issued.secret
        )));
        let fallback = Arc::new(RecordingFallback::default());
        let verifier = ApiTokenVerifier::new(service, Arc::<RecordingFallback>::clone(&fallback));
        let output = Arc::new(Mutex::new(Vec::<u8>::new()));
        let writer = Captured(Arc::clone(&output));
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_target(false)
            .with_writer(move || writer.clone())
            .finish();
        let capturing = baukit_test::capture_default(subscriber);
        for _ in 0..20 {
            let error = verifier
                .verify(&issued.secret)
                .await
                .expect_err("store unavailable");
            assert!(matches!(error, VerificationError::Unavailable));
            assert!(!format!("{error:?}: {error}").contains(&issued.secret));
        }
        drop(capturing);
        assert!(fallback.seen.lock().expect("seen lock").is_empty());
        let logs = String::from_utf8(output.lock().expect("capture lock").clone()).expect("logs");
        let lines = logs
            .matches("ERROR API token store verification failed")
            .count();
        assert_eq!(lines, 1, "{logs}");
        assert!(logs.contains("store_error_kind=\"internal\""));
        assert!(!logs.contains(&issued.secret));
        assert!(!logs.contains("database failure with private material"));
    }
}

#[tokio::test]
async fn unmarked_credentials_fall_through_to_the_jwt_verifier() {
    let fallback = Arc::new(RecordingFallback::default());
    let (_store, service) = service();
    let verifier = ApiTokenVerifier::new(service, Arc::<RecordingFallback>::clone(&fallback));

    let principal = verifier
        .verify("eyJhbGciOiJIUzI1NiJ9.e30.signature")
        .await
        .expect("fallback verification");

    assert_eq!(principal.subject(), "oidc-subject");
    assert!(principal.api_token().is_none());
    assert_eq!(
        fallback.seen.lock().expect("seen lock").as_slice(),
        ["eyJhbGciOiJIUzI1NiJ9.e30.signature"]
    );
}

#[tokio::test]
async fn marked_credentials_never_reach_the_jwt_verifier() {
    let fallback = Arc::new(RecordingFallback::default());
    let (_store, service) = service();
    let owner_id = Uuid::now_v7();
    let issued = service
        .issue(owner_id, current_request("Automation"))
        .await
        .expect("issue token");
    let verifier = ApiTokenVerifier::new(service, Arc::<RecordingFallback>::clone(&fallback));

    let principal = verifier.verify(&issued.secret).await.expect("verify token");
    assert_eq!(principal.subject(), owner_id.to_string());
    assert!(principal.issuer().is_none());
    assert_eq!(principal.api_token(), Some(&issued.token));
    assert_eq!(principal.client_id(), None);

    assert!(matches!(
        verifier.verify("bk_malformed").await,
        Err(VerificationError::InvalidSignature)
    ));
    assert!(fallback.seen.lock().expect("seen lock").is_empty());
}

#[derive(Clone, Copy)]
enum Accounts {
    Known(&'static str),
    Unreachable,
}

impl ApiTokenAuditAccount for Accounts {
    async fn subject_of(&self, _owner_id: Uuid) -> Result<String, ApiTokenStoreError> {
        match self {
            Self::Known(subject) => Ok((*subject).to_owned()),
            Self::Unreachable => Err(ApiTokenStoreError::internal("no connection")),
        }
    }
}

#[tokio::test]
async fn the_principal_has_the_subject_that_the_account_of_the_service_resolves() {
    let (_store, service) = service();
    let issued = service
        .issue(Uuid::now_v7(), current_request("Automation"))
        .await
        .expect("issue token");
    let verifier = |accounts| {
        ApiTokenVerifier::new(
            service.clone().with_audit_account(accounts),
            Arc::new(RecordingFallback::default()),
        )
    };

    let principal = verifier(Accounts::Known("alice"))
        .verify(&issued.secret)
        .await
        .expect("verify token");
    assert_eq!(principal.subject(), "alice");
    assert_eq!(principal.api_token(), Some(&issued.token));

    assert!(matches!(
        verifier(Accounts::Unreachable).verify(&issued.secret).await,
        Err(VerificationError::Unavailable)
    ));
}

#[tokio::test]
async fn expired_api_tokens_surface_as_expired_verification_failures() {
    let fallback = Arc::new(RecordingFallback::default());
    let (_store, service) = service();
    let issued = service
        .issue_at(
            Uuid::now_v7(),
            NewApiToken {
                expires_at: instant() - SignedDuration::from_mins(1),
                ..request("Automation")
            },
            instant() - SignedDuration::from_mins(2),
        )
        .await
        .expect("issue token");
    let verifier = ApiTokenVerifier::new(service, fallback);

    assert!(matches!(
        verifier.verify(&issued.secret).await,
        Err(VerificationError::Expired)
    ));
}

#[tokio::test]
async fn principal_middleware_accepts_oidc_and_api_token_verifiers() {
    use axum::{
        Router,
        body::Body,
        http::{Request, StatusCode, header},
        middleware,
        routing::get,
    };
    use tower::ServiceExt as _;

    async fn handler(principal: Principal) -> String {
        principal.subject().to_owned()
    }

    let fallback = Arc::new(RecordingFallback::default());
    let (_store, service) = service();
    let owner_id = Uuid::now_v7();
    let live = service
        .issue(owner_id, current_request("Live"))
        .await
        .expect("issue live token");
    let revoked = service
        .issue(owner_id, current_request("Revoked"))
        .await
        .expect("issue revoked token");
    service
        .revoke_at(owner_id, revoked.token.id, instant())
        .await
        .expect("revoke token");

    let auth = AuthState::new(ApiTokenVerifier::new(
        service,
        Arc::<RecordingFallback>::clone(&fallback),
    ));
    let router = Router::new()
        .route("/", get(handler))
        .with_state(auth.clone())
        .layer(middleware::from_fn_with_state(auth, establish_principal));
    let request = |secret: &str| {
        Request::builder()
            .uri("/")
            .header(header::AUTHORIZATION, format!("Bearer {secret}"))
            .body(Body::empty())
            .expect("request")
    };

    let accepted = router
        .clone()
        .oneshot(request(&live.secret))
        .await
        .expect("response");
    assert_eq!(accepted.status(), StatusCode::OK);

    let oidc = router
        .clone()
        .oneshot(request("eyJhbGciOiJIUzI1NiJ9.e30.signature"))
        .await
        .expect("response");
    assert_eq!(oidc.status(), StatusCode::OK);
    assert_eq!(
        fallback.seen.lock().expect("seen lock").as_slice(),
        ["eyJhbGciOiJIUzI1NiJ9.e30.signature"]
    );

    let rejected = router
        .oneshot(request(&revoked.secret))
        .await
        .expect("response");
    assert_eq!(rejected.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        rejected.headers()[header::WWW_AUTHENTICATE],
        "Bearer error=\"invalid_token\", error_description=\"invalid\""
    );
}

#[tokio::test]
async fn generation_covers_the_whole_base62_alphabet() {
    let (_store, service) = service();
    let owner_id = Uuid::now_v7();
    let mut seen = std::collections::HashSet::new();
    for _ in 0..200 {
        let issued = service
            .issue_at(owner_id, request("Sampling"), instant())
            .await
            .expect("issue token");
        seen.extend(issued.secret[DEFAULT_API_TOKEN_MARKER.len()..].bytes());
    }

    assert_eq!(seen.len(), BASE62.len());
}

#[test]
fn hashing_is_sha256_and_never_returns_the_secret() {
    let hash = hash_api_token("bk_0123456789ABCDEFGHIJKLMNOPQRSTUV");

    assert_eq!(hash.len(), 32);
    assert_ne!(hash, b"bk_0123456789ABCDEFGHIJKLMNOPQRSTUV".to_vec());
    assert_eq!(hash, hash_api_token("bk_0123456789ABCDEFGHIJKLMNOPQRSTUV"));
    assert_ne!(hash, hash_api_token("bk_0123456789ABCDEFGHIJKLMNOPQRSTUW"));
}

#[tokio::test]
async fn issue_and_revoke_record_one_audit_action_each() {
    let (_store, service) = service();
    let audit = baukit_audit::RecordingAuditEvents::new();
    let service = service.with_audit_events(audit.clone());
    let owner_id = Uuid::now_v7();
    let issued = service
        .issue_at(owner_id, request("Automation"), instant())
        .await
        .expect("issue");
    let token_id = issued.token.id;
    service
        .revoke_at(owner_id, token_id, instant())
        .await
        .expect("revoke");
    service
        .revoke_at(owner_id, token_id, instant())
        .await
        .expect_err("second revoke finds nothing");

    let account = vec![owner_id.hyphenated().to_string()];
    assert_eq!(
        audit.actions(),
        [
            baukit_audit::RecordedAction {
                event_type: "api_token_created",
                accounts: account.clone(),
            },
            baukit_audit::RecordedAction {
                event_type: "api_token_revoked",
                accounts: account,
            },
        ]
    );
}

#[derive(Clone, Default)]
struct RecordedPermissions(std::sync::Arc<std::sync::Mutex<Vec<Vec<String>>>>);

impl baukit_audit::AuditEvents for RecordedPermissions {
    async fn record(
        &self,
        action: baukit_audit::AuditAction<'_>,
        _at: Timestamp,
    ) -> Result<(), baukit_audit::AuditError> {
        if let baukit_audit::AuditAction::ApiTokenCreated { permissions, .. } = action {
            let codes = permissions
                .iter()
                .map(|code| code.as_str().to_owned())
                .collect();
            self.0.lock().expect("permissions").push(codes);
        }
        Ok(())
    }
}

#[tokio::test]
async fn a_new_token_is_recorded_with_what_it_may_do() {
    let (_store, service) = service();
    let audit = RecordedPermissions::default();
    let service = service.with_audit_events(audit.clone());
    let issued = service
        .issue_at(Uuid::now_v7(), request("Automation"), instant())
        .await
        .expect("issue");

    let granted: Vec<String> = issued.token.grants.into_iter().collect();
    assert!(!granted.is_empty());
    assert_eq!(*audit.0.lock().expect("permissions"), [granted]);
}
