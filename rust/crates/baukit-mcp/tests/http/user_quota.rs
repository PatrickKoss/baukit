use std::sync::Mutex;

use super::*;

const USER_KEY_PREFIX: &str = "mcp:user:";

/// Maps every `<user>-<device>` identity onto the product user `<user>`.
struct LinkedIdentityPolicy;

impl baukit_mcp::AuthenticationPolicy for LinkedIdentityPolicy {
    async fn authenticate(
        &self,
        principal: &baukit_mcp::VerifiedPrincipal,
        _token: &str,
    ) -> Result<Principal, PolicyDenial> {
        let user = principal
            .subject()
            .split_once('-')
            .map_or(principal.subject(), |(user, _)| user)
            .to_owned();
        Ok(Principal::from(principal.clone())
            .with_subject(user)
            .with_scopes(vec!["identity:read".into(), "account:read".into()]))
    }
}

#[derive(Default)]
struct RecordingStore {
    inner: InMemoryRateLimitStore,
    keys: Mutex<Vec<String>>,
    fail_user_bucket: bool,
}

impl RecordingStore {
    fn keys(&self) -> Vec<String> {
        self.keys
            .lock()
            .map(|keys| keys.clone())
            .unwrap_or_default()
    }
}

impl RateLimitStore for RecordingStore {
    async fn check_and_consume(
        &self,
        key: &str,
        quota: Quota,
    ) -> Result<RateLimitDecision, RateLimitStoreError> {
        if let Ok(mut keys) = self.keys.lock() {
            keys.push(key.to_owned());
        }
        if self.fail_user_bucket && key.starts_with(USER_KEY_PREFIX) {
            return Err(RateLimitStoreError::unavailable("user bucket down"));
        }
        self.inner.check_and_consume(key, quota).await
    }
}

async fn user_app(config: McpConfig, store: Arc<RecordingStore>) -> Result<Router, Box<dyn Error>> {
    Ok(router(
        config.clone(),
        verifier(&config).await?,
        McpServices::new(Arc::new(IdentityTool)),
        store,
        Arc::new(LinkedIdentityPolicy),
    )
    .await?)
}

fn identity_keys(store: &RecordingStore) -> Vec<String> {
    store
        .keys()
        .into_iter()
        .filter(|key| !key.starts_with(USER_KEY_PREFIX))
        .collect()
}

fn user_keys(store: &RecordingStore) -> Vec<String> {
    store
        .keys()
        .into_iter()
        .filter(|key| key.starts_with(USER_KEY_PREFIX))
        .collect()
}

fn mint(
    issuer: &MockOidcServer,
    config: &McpConfig,
    subject: &str,
) -> Result<String, Box<dyn Error>> {
    Ok(issuer.mint(&issuer.claims(subject, &config.resource_url, Duration::from_secs(300))?)?)
}

#[tokio::test]
async fn user_bucket_defaults_to_the_identity_quota() -> Result<(), Box<dyn Error>> {
    let issuer = MockOidcServer::start().await?;
    let mut config = config(&issuer);
    config.requests_per_minute = 2;
    assert_eq!(config.user_requests_per_minute, None);
    let store = Arc::new(RecordingStore::default());
    let app = user_app(config.clone(), Arc::clone(&store)).await?;
    let web = mint(&issuer, &config, "alice-web")?;
    let cli = mint(&issuer, &config, "alice-cli")?;

    assert_eq!(send(&app, Some(&web), list()).await?.0, StatusCode::OK);
    assert_eq!(send(&app, Some(&cli), list()).await?.0, StatusCode::OK);
    assert_eq!(
        send(&app, Some(&web), list()).await?.0,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(user_keys(&store).len(), 3);
    Ok(())
}

#[tokio::test]
async fn oauth_clients_of_one_subject_get_own_buckets_and_share_the_user_bucket()
-> Result<(), Box<dyn Error>> {
    let issuer = MockOidcServer::start().await?;
    let mut config = config(&issuer);
    config.requests_per_minute = 1;
    config.user_requests_per_minute = Some(2);
    let store = Arc::new(RecordingStore::default());
    let app = user_app(config.clone(), Arc::clone(&store)).await?;
    let client = |azp: &str| -> Result<String, Box<dyn Error>> {
        Ok(issuer.mint(
            &issuer
                .claims("alice", &config.resource_url, Duration::from_secs(300))?
                .claim("azp", azp),
        )?)
    };

    assert_eq!(
        send(&app, Some(&client("web")?), list()).await?.0,
        StatusCode::OK
    );
    assert_eq!(
        send(&app, Some(&client("cli")?), list()).await?.0,
        StatusCode::OK
    );
    assert_eq!(
        send(&app, Some(&client("ide")?), list()).await?.0,
        StatusCode::TOO_MANY_REQUESTS
    );

    let identities = identity_keys(&store);
    assert_eq!(identities.len(), 3);
    assert_ne!(identities[0], identities[1]);
    assert_ne!(identities[1], identities[2]);
    let users = user_keys(&store);
    assert_eq!(users.len(), 3);
    assert!(users.iter().all(|key| key == &users[0]));
    Ok(())
}

#[tokio::test]
async fn api_tokens_of_one_user_get_own_buckets_and_share_the_user_bucket()
-> Result<(), Box<dyn Error>> {
    use baukit_auth::{ApiTokenService, ApiTokenVerifier};

    let issuer = MockOidcServer::start().await?;
    let mut config = config(&issuer);
    config.requests_per_minute = 1;
    config.user_requests_per_minute = Some(2);
    let tokens = ApiTokenService::new(Arc::new(InMemoryApiTokenStore::new()));
    let mut secrets = Vec::new();
    for name in ["laptop", "ci", "phone"] {
        let issued = tokens
            .issue(
                API_TOKEN_OWNER.parse()?,
                api_token_request(name, &["identity:read"]),
            )
            .await?;
        secrets.push(issued.secret);
    }
    let store = Arc::new(RecordingStore::default());
    let app = router(
        config.clone(),
        ApiTokenVerifier::new(tokens, verifier(&config).await?),
        McpServices::new(Arc::new(IdentityTool)),
        Arc::clone(&store),
        Arc::new(JwtOnlyPolicy),
    )
    .await?;

    assert_eq!(
        send(&app, Some(&secrets[0]), list()).await?.0,
        StatusCode::OK
    );
    assert_eq!(
        send(&app, Some(&secrets[1]), list()).await?.0,
        StatusCode::OK
    );
    assert_eq!(
        send(&app, Some(&secrets[2]), list()).await?.0,
        StatusCode::TOO_MANY_REQUESTS
    );

    let identities = identity_keys(&store);
    assert_eq!(identities.len(), 3);
    assert!(identities.iter().all(|key| key.starts_with("mcp:token:")));
    assert_ne!(identities[0], identities[1]);
    assert_ne!(identities[1], identities[2]);
    let users = user_keys(&store);
    assert_eq!(users.len(), 3);
    assert!(users.iter().all(|key| key == &users[0]));
    Ok(())
}

#[tokio::test]
async fn user_quota_bounds_one_user_across_identities() -> Result<(), Box<dyn Error>> {
    let issuer = MockOidcServer::start().await?;
    let mut config = config(&issuer);
    config.user_requests_per_minute = Some(2);
    let store = Arc::new(RecordingStore::default());
    let app = user_app(config.clone(), Arc::clone(&store)).await?;
    let web = mint(&issuer, &config, "alice-web")?;
    let cli = mint(&issuer, &config, "alice-cli")?;

    assert_eq!(send(&app, Some(&web), list()).await?.0, StatusCode::OK);
    assert_eq!(send(&app, Some(&cli), list()).await?.0, StatusCode::OK);
    let (status, headers, body) = send(&app, Some(&web), list()).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(headers[header::RETRY_AFTER].to_str()?.parse::<u64>()? > 0);
    assert_eq!(body, json!({"error": "rate_limited"}));
    assert_eq!(
        send(&app, Some(&cli), list()).await?.0,
        StatusCode::TOO_MANY_REQUESTS
    );

    let bob = mint(&issuer, &config, "bob-web")?;
    assert_eq!(send(&app, Some(&bob), list()).await?.0, StatusCode::OK);

    let users = user_keys(&store);
    assert_eq!(users.len(), 5);
    assert!(users[..4].iter().all(|key| key == &users[0]));
    assert_ne!(users[4], users[0]);
    for key in store.keys() {
        for plain in [issuer.issuer(), "alice", "bob", "mcp.example"] {
            assert!(!key.contains(plain), "{key} leaks {plain}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn user_bucket_store_failure_fails_closed() -> Result<(), Box<dyn Error>> {
    let issuer = MockOidcServer::start().await?;
    let mut config = config(&issuer);
    config.user_requests_per_minute = Some(10);
    let store = Arc::new(RecordingStore {
        fail_user_bucket: true,
        ..Default::default()
    });
    let app = user_app(config.clone(), store).await?;
    let (status, headers, body) =
        send(&app, Some(&mint(&issuer, &config, "alice-web")?), list()).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(headers[header::RETRY_AFTER], "1");
    assert_eq!(body, json!({"error": "rate_limit_unavailable"}));
    Ok(())
}
