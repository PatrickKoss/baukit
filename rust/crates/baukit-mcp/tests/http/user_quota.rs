use std::sync::Mutex;

use super::*;

const USER_KEY_PREFIX: &str = "mcp:4:user:";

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

fn mint(
    issuer: &MockOidcServer,
    config: &McpConfig,
    subject: &str,
) -> Result<String, Box<dyn Error>> {
    Ok(issuer.mint(&issuer.claims(subject, &config.resource_url, Duration::from_secs(300))?)?)
}

#[tokio::test]
async fn without_a_user_quota_only_the_identity_bucket_is_consumed() -> Result<(), Box<dyn Error>> {
    let issuer = MockOidcServer::start().await?;
    let config = config(&issuer);
    let store = Arc::new(RecordingStore::default());
    let app = user_app(config.clone(), Arc::clone(&store)).await?;
    for subject in ["alice-web", "alice-cli", "alice-web"] {
        let (status, _, _) = send(&app, Some(&mint(&issuer, &config, subject)?), list()).await?;
        assert_eq!(status, StatusCode::OK);
    }
    let keys = store.keys();
    assert_eq!(keys.len(), 3);
    assert!(keys.iter().all(|key| !key.starts_with(USER_KEY_PREFIX)));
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

    let user_keys: Vec<_> = store
        .keys()
        .into_iter()
        .filter(|key| key.starts_with(USER_KEY_PREFIX))
        .collect();
    assert_eq!(user_keys.len(), 5);
    assert!(user_keys[0].ends_with(":5:alice"));
    assert!(user_keys[4].ends_with(":3:bob"));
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
    assert_eq!(body, json!({"error": "rate_limit_unavailable"}));
    Ok(())
}
