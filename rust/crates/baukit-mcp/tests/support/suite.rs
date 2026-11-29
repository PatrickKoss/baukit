use super::*;
use baukit_mcp::{
    CancellationToken, SuiteLinksTool, SuiteOwnerFuture, SuiteOwnerResolver, tool_schema,
};
use baukit_suite::{
    domain::{DeliveryHealth, EncryptedPayload, LinkRole, LinkStatus, RewardMode, SuiteLink},
    services::{SuiteLinksRead, SuiteServiceError},
};
use std::sync::Mutex;
use uuid::Uuid;

#[derive(Default)]
struct Owners {
    mappings: Vec<(String, Uuid)>,
    principals: Mutex<Vec<Principal>>,
}

impl SuiteOwnerResolver for Owners {
    fn resolve<'a>(&'a self, principal: &'a Principal) -> SuiteOwnerFuture<'a> {
        Box::pin(async move {
            self.principals
                .lock()
                .expect("principals")
                .push(principal.clone());
            Ok(self.mappings.iter().find_map(|(subject, owner)| {
                (subject == principal.verified_identity().subject()).then_some(*owner)
            }))
        })
    }
}

fn owners(mappings: &[(&str, Uuid)]) -> Arc<Owners> {
    Arc::new(Owners {
        mappings: mappings
            .iter()
            .map(|(subject, owner)| ((*subject).into(), *owner))
            .collect(),
        ..Default::default()
    })
}

struct Links {
    links: Vec<SuiteLink>,
    owners: Mutex<Vec<Uuid>>,
    fail: bool,
    leak: bool,
}

#[async_trait::async_trait]
impl SuiteLinksRead for Links {
    async fn list(&self, owner: Uuid) -> Result<Vec<SuiteLink>, SuiteServiceError> {
        self.owners.lock().expect("owners").push(owner);
        if self.fail {
            return Err(SuiteServiceError::Unavailable);
        }
        Ok(self
            .links
            .iter()
            .filter(|link| self.leak || link.user_id == owner)
            .cloned()
            .collect())
    }
}

fn test_link(owner: Uuid, id: Uuid) -> SuiteLink {
    let now = "2026-10-06T09:00:00Z".parse().expect("valid fixture");
    SuiteLink {
        id,
        user_id: owner,
        peer_app: "beta".into(),
        role: LinkRole::Initiator,
        remote_link_id: "0199ba71-6000-7000-8000-000000000003"
            .parse()
            .expect("valid fixture"),
        remote_subject: "sender-subject".into(),
        remote_display_name: None,
        suite_subject: None,
        status: LinkStatus::Active,
        secret: EncryptedPayload {
            ciphertext: vec![1],
            nonce: vec![2],
            key_version: 1,
            record_id: None,
        },
        sends: vec!["alpha.activity.completed".into()],
        receives: vec!["beta.activity.completed".into()],
        share_xp: true,
        reward_mode: RewardMode::Native,
        delivery_health: DeliveryHealth::Healthy,
        consecutive_failures: 0,
        next_probe_at: None,
        failed_probes: 0,
        last_delivery_at: None,
        last_failure_at: None,
        last_failure_code: None,
        last_received_at: None,
        created_at: now,
        updated_at: now,
        revoked_at: None,
    }
}

fn reader(links: Vec<SuiteLink>) -> Arc<Links> {
    Arc::new(Links {
        links,
        owners: Mutex::new(Vec::new()),
        fail: false,
        leak: false,
    })
}

#[tokio::test]
async fn suite_tool_rejects_unmapped_uuid_subjects_without_reading_links()
-> Result<(), Box<dyn Error>> {
    let issuer = MockOidcServer::start().await?;
    let config = config(&issuer);
    let subject = Uuid::from_u128(101);
    let links = reader(vec![test_link(subject, Uuid::from_u128(1))]);
    let owners = owners(&[]);
    let services = McpServices::new(Arc::new(IdentityTool))
        .with_suite_links(Arc::<Links>::clone(&links), Arc::<Owners>::clone(&owners));
    let app = router(
        config.clone(),
        verifier(&config).await?,
        services,
        Arc::new(InMemoryRateLimitStore::default()),
        Arc::new(JwtOnlyPolicy),
    )
    .await?;
    let token = issuer.mint(
        &issuer
            .claims(
                subject.to_string(),
                &config.resource_url,
                Duration::from_secs(300),
            )?
            .claim("scope", "links:read"),
    )?;
    let (status, _, body) = send(
        &app,
        Some(&token),
        json!({
            "jsonrpc":"2.0", "id":22, "method":"tools/call",
            "params":{"name":"list_suite_links","arguments":{}}
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["result"]["isError"], true);
    let expected = json!({"code":"unauthenticated","message":"Product account identity required"});
    assert_eq!(body["result"]["structuredContent"], expected);
    jsonschema::validator_for(&SuiteLinksTool::definition().output_schema.ok_or("schema")?)?
        .validate(&expected)
        .map_err(|error| error.to_string())?;
    assert!(links.owners.lock().expect("owners").is_empty());
    assert_eq!(owners.principals.lock().expect("principals").len(), 1);

    let tool = SuiteLinksTool::new(Arc::<Links>::clone(&links), owners);
    let rewritten = Principal::new("unmapped-subject").with_subject(subject.to_string());
    let error = tool
        .call(
            &rewritten,
            "list_suite_links",
            json!({}),
            Default::default(),
        )
        .await
        .expect_err("rewriting the subject must not bypass owner resolution");
    assert_eq!(error.code, "unauthenticated");
    assert!(links.owners.lock().expect("owners").is_empty());
    Ok(())
}

async fn assert_ungranted_api_tokens_are_denied(
    app: &Router,
    tokens: &baukit_auth::ApiTokenService<impl baukit_auth::ApiTokenStore>,
    token_owner: Uuid,
    message: &Value,
) -> Result<(), Box<dyn Error>> {
    use baukit_auth::NewApiToken;
    for grants in [vec![], vec!["items:read"]] {
        let denied = tokens
            .issue(token_owner, NewApiToken::new("Denied").with_grants(grants))
            .await?;
        let (status, _, body) = send(app, Some(&denied.secret), list()).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["result"]["tools"], json!([]));
        let (status, headers, body) = send(app, Some(&denied.secret), message.clone()).await?;
        assert_insufficient_scope(status, &headers, &body, "scope=\"links:read\"")?;
    }
    Ok(())
}

fn assert_resolved_api_token_principal(
    owners: &Owners,
    issued: &baukit_auth::IssuedApiToken,
) -> Result<(), Box<dyn Error>> {
    let resolved = owners.principals.lock().expect("principals").clone();
    assert_eq!(resolved.len(), 1);
    assert_eq!(resolved[0].subject(), API_TOKEN_OWNER);
    assert_eq!(resolved[0].issuer(), None);
    assert_eq!(resolved[0].client_id(), None);
    assert_eq!(resolved[0].scopes(), &issued.token.grants);
    let identity = resolved[0].verified_identity();
    assert_eq!(identity.api_token().ok_or("API token")?.id, issued.token.id);
    assert!(identity.scopes().is_empty());
    assert_eq!(identity.authenticated_at(), Some(issued.token.created_at));
    Ok(())
}

#[tokio::test]
async fn suite_tool_uses_api_token_grants_and_resolves_the_product_owner()
-> Result<(), Box<dyn Error>> {
    use baukit_auth::{ApiTokenVerifier, NewApiToken};

    let issuer = MockOidcServer::start().await?;
    let config = config(&issuer);
    let (_, tokens) = InMemoryApiTokenStore::with_service();
    let token_owner: Uuid = API_TOKEN_OWNER.parse()?;
    let owner = Uuid::from_u128(101);
    let id = Uuid::from_u128(1);
    let links = reader(vec![
        test_link(owner, id),
        test_link(token_owner, Uuid::from_u128(2)),
    ]);
    let owners = owners(&[(API_TOKEN_OWNER, owner)]);
    let app = router(
        config.clone(),
        Arc::new(ApiTokenVerifier::new(
            tokens.clone(),
            verifier(&config).await?,
        )),
        McpServices::new(Arc::new(IdentityTool))
            .with_suite_links(Arc::<Links>::clone(&links), Arc::<Owners>::clone(&owners)),
        Arc::new(InMemoryRateLimitStore::default()),
        Arc::new(JwtOnlyPolicy),
    )
    .await?;
    let message = json!({"jsonrpc":"2.0","id":20,"method":"tools/call",
        "params":{"name":"list_suite_links","arguments":{}}});
    assert_ungranted_api_tokens_are_denied(&app, &tokens, token_owner, &message).await?;
    assert!(links.owners.lock().expect("owners").is_empty());
    assert!(owners.principals.lock().expect("principals").is_empty());

    let issued = tokens
        .issue(
            token_owner,
            NewApiToken::new("Links").with_grants(["links:read"]),
        )
        .await?;
    let (status, _, body) = send(&app, Some(&issued.secret), list()).await?;
    assert_eq!(status, StatusCode::OK);
    let listed = body["result"]["tools"].as_array().ok_or("tools")?;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["name"], "list_suite_links");
    let (status, _, body) = send(&app, Some(&issued.secret), message.clone()).await?;
    assert_eq!(status, StatusCode::OK);
    let returned = body["result"]["structuredContent"]["links"]
        .as_array()
        .ok_or("links")?;
    assert_eq!(returned.len(), 1);
    assert_eq!(returned[0]["id"], id.to_string());
    assert_eq!(*links.owners.lock().expect("owners"), [owner]);
    assert_resolved_api_token_principal(&owners, &issued)?;

    let unmapped = tokens
        .issue(
            Uuid::from_u128(102),
            NewApiToken::new("Unmapped").with_grants(["links:read"]),
        )
        .await?;
    let (status, _, body) = send(&app, Some(&unmapped.secret), message).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["result"]["isError"], true);
    assert_eq!(
        body["result"]["structuredContent"]["code"],
        "unauthenticated"
    );
    assert_eq!(*links.owners.lock().expect("owners"), [owner]);
    Ok(())
}

struct UnavailableOwners;

impl SuiteOwnerResolver for UnavailableOwners {
    fn resolve<'a>(&'a self, _principal: &'a Principal) -> SuiteOwnerFuture<'a> {
        Box::pin(async {
            Err(ToolError::new(
                "service_unavailable",
                "Account lookup unavailable",
            ))
        })
    }
}

struct PendingOwners(tokio::sync::Notify);

impl SuiteOwnerResolver for PendingOwners {
    fn resolve<'a>(&'a self, _principal: &'a Principal) -> SuiteOwnerFuture<'a> {
        Box::pin(async {
            self.0.notify_one();
            std::future::pending().await
        })
    }
}

#[tokio::test]
async fn suite_tool_preserves_safe_resolver_errors_and_cancels_pending_lookups()
-> Result<(), Box<dyn Error>> {
    let links = reader(Vec::new());
    let principal = Principal::new("idp-subject");
    let tool = SuiteLinksTool::new(Arc::<Links>::clone(&links), Arc::new(UnavailableOwners));
    let error = tool
        .call(
            &principal,
            "list_suite_links",
            json!({}),
            Default::default(),
        )
        .await
        .expect_err("resolver unavailable");
    assert_eq!(error.code, "service_unavailable");
    assert_eq!(error.message, "Account lookup unavailable");

    let owners = Arc::new(PendingOwners(Default::default()));
    let tool = SuiteLinksTool::new(
        Arc::<Links>::clone(&links),
        Arc::<PendingOwners>::clone(&owners),
    );
    let cancellation = CancellationToken::new();
    let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            tool.call(
                &principal,
                "list_suite_links",
                json!({}),
                cancellation.clone()
            ),
            async {
                owners.0.notified().await;
                cancellation.cancel();
            },
        )
    })
    .await?;
    assert_eq!(result.expect_err("cancelled lookup").code, "cancelled");
    assert!(links.owners.lock().expect("owners").is_empty());
    Ok(())
}

fn assert_single_link_output(output: &Value, id: Uuid) -> Result<(), Box<dyn Error>> {
    let expected = json!({"links":[{
        "id":id,"peerApp":"beta","sends":["alpha.activity.completed"],"receives":["beta.activity.completed"],
        "status":"active","createdAt":"2026-10-06T09:00:00Z","updatedAt":"2026-10-06T09:00:00Z"
    }],"nextCursor":null});
    assert_eq!(output, &expected);
    jsonschema::validator_for(
        SuiteLinksTool::definition()
            .output_schema
            .as_ref()
            .ok_or("schema")?,
    )?
    .validate(&expected)
    .map_err(|error| error.to_string())?;
    Ok(())
}

async fn assert_other_subject_sees_only_its_link(
    app: &Router,
    issuer: &MockOidcServer,
    config: &McpConfig,
    other_subject: &str,
) -> Result<(), Box<dyn Error>> {
    let other_token = issuer.mint(
        &issuer
            .claims(
                other_subject,
                &config.resource_url,
                Duration::from_secs(300),
            )?
            .claim("scope", "links:read"),
    )?;
    let (_, _, body) = send(app, Some(&other_token), json!({"jsonrpc":"2.0","id":21,"method":"tools/call","params":{"name":"list_suite_links","arguments":{}}})).await?;
    assert_eq!(
        body["result"]["structuredContent"]["links"]
            .as_array()
            .ok_or("links")?
            .len(),
        1
    );
    assert_eq!(
        body["result"]["structuredContent"]["links"][0]["id"],
        Uuid::from_u128(4).to_string()
    );
    Ok(())
}

#[tokio::test]
async fn suite_tool_enforces_mcp_scope_and_uses_only_the_verified_owner()
-> Result<(), Box<dyn Error>> {
    let issuer = MockOidcServer::start().await?;
    let config = config(&issuer);
    let owner = Uuid::from_u128(1);
    let other = Uuid::from_u128(2);
    let id = Uuid::from_u128(3);
    let links = reader(vec![
        test_link(owner, id),
        test_link(other, Uuid::from_u128(4)),
    ]);
    let subject = Uuid::from_u128(101).to_string();
    let other_subject = Uuid::from_u128(102).to_string();
    let owners = owners(&[(&subject, owner), (&other_subject, other)]);
    let services = McpServices::new(Arc::new(IdentityTool))
        .with_suite_links(Arc::<Links>::clone(&links), Arc::<Owners>::clone(&owners));
    let schema = baukit_mcp::service_schema(&services)?;
    assert_eq!(
        schema["tools"]["scopes"]["list_suite_links"],
        json!(["links:read"])
    );
    let app = router(
        config.clone(),
        verifier(&config).await?,
        services,
        Arc::new(InMemoryRateLimitStore::default()),
        Arc::new(JwtOnlyPolicy),
    )
    .await?;
    let claims = issuer.claims(&subject, &config.resource_url, Duration::from_secs(300))?;
    let message = json!({"jsonrpc":"2.0","id":20,"method":"tools/call","params":{"name":"list_suite_links","arguments":{}}});
    let denied = issuer.mint(&claims.clone().claim("scope", "items:read"))?;
    let (status, headers, body) = send(&app, Some(&denied), message.clone()).await?;
    assert_insufficient_scope(status, &headers, &body, "scope=\"links:read\"")?;
    assert!(links.owners.lock().expect("owners").is_empty());
    assert!(owners.principals.lock().expect("principals").is_empty());
    let (_, _, listed) = send(&app, Some(&denied), list()).await?;
    assert_eq!(listed["result"]["tools"], json!([]));
    let rest_token = issuer.mint(
        &issuer
            .claims(owner.to_string(), "product-rest", Duration::from_secs(300))?
            .claim("scope", "links:read"),
    )?;
    let (status, _, _) = send(&app, Some(&rest_token), message.clone()).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(links.owners.lock().expect("owners").is_empty());
    let product_token =
        issuer.mint(&claims.clone().claim("scope", "identity:read account:read"))?;
    let (status, _, product) = send(&app, Some(&product_token), call()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(product["result"]["structuredContent"]["subject"], subject);
    let token = issuer.mint(&claims.claim("scope", "links:read"))?;
    let (status, _, body) = send(&app, Some(&token), message).await?;
    assert_eq!(status, StatusCode::OK);
    assert_single_link_output(&body["result"]["structuredContent"], id)?;
    assert_eq!(*links.owners.lock().expect("owners"), [owner]);
    let resolved = owners.principals.lock().expect("principals").clone();
    assert_eq!(resolved.len(), 1);
    assert_eq!(resolved[0].subject(), subject);
    assert_eq!(resolved[0].issuer(), Some(issuer.issuer()));
    assert_other_subject_sees_only_its_link(&app, &issuer, &config, &other_subject).await
}

#[tokio::test]
async fn suite_tool_pages_without_duplicates_and_rejects_account_arguments()
-> Result<(), Box<dyn Error>> {
    let owner = Uuid::from_u128(1);
    let source = reader(
        (1..=101)
            .rev()
            .map(|id| test_link(owner, Uuid::from_u128(id)))
            .collect(),
    );
    let owners = owners(&[("idp-subject", owner)]);
    let tool = SuiteLinksTool::new(Arc::<Links>::clone(&source), Arc::<Owners>::clone(&owners));
    let principal = Principal::new("idp-subject");
    let page = tool
        .call(
            &principal,
            "list_suite_links",
            json!({}),
            Default::default(),
        )
        .await?;
    assert_eq!(page["links"].as_array().ok_or("links")?.len(), 100);
    assert_eq!(page["nextCursor"], Uuid::from_u128(100).to_string());
    let page = tool
        .call(
            &principal,
            "list_suite_links",
            json!({"after":page["nextCursor"]}),
            Default::default(),
        )
        .await?;
    assert_eq!(page["links"].as_array().ok_or("links")?.len(), 1);
    assert_eq!(page["links"][0]["id"], Uuid::from_u128(101).to_string());
    assert!(page["nextCursor"].is_null());
    assert_tool_call_rejections(&tool, &principal).await;
    assert_eq!(source.owners.lock().expect("owners").len(), 2);
    let empty = SuiteLinksTool::new(reader(Vec::new()), owners);
    assert_eq!(
        empty
            .call(
                &principal,
                "list_suite_links",
                json!({}),
                Default::default()
            )
            .await?,
        json!({"links":[],"nextCursor":null})
    );
    let schema = tool_schema(&tool.tools())?;
    assert!(schema.to_string().contains("list_suite_links"));
    Ok(())
}

async fn assert_tool_call_rejections(tool: &SuiteLinksTool, principal: &Principal) {
    for args in [
        json!({"owner":Uuid::nil()}),
        json!({"after":"invalid"}),
        json!({"after":null}),
        json!([]),
        json!([null]),
    ] {
        assert_eq!(
            tool.call(principal, "list_suite_links", args, Default::default())
                .await
                .expect_err("arguments")
                .code,
            "invalid_arguments"
        );
    }
    assert_eq!(
        tool.call(
            &Principal::new("unmapped-subject"),
            "list_suite_links",
            json!({}),
            Default::default()
        )
        .await
        .expect_err("identity")
        .code,
        "unauthenticated"
    );
    assert_eq!(
        tool.call(principal, "other_tool", json!({}), Default::default())
            .await
            .expect_err("tool")
            .code,
        "unknown_tool"
    );
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert_eq!(
        tool.call(principal, "list_suite_links", json!({}), cancelled)
            .await
            .expect_err("cancelled")
            .code,
        "cancelled"
    );
}

#[tokio::test]
async fn suite_tool_redacts_service_errors_and_rejects_foreign_owner_rows() {
    let owner = Uuid::from_u128(1);
    let principal = Principal::new("idp-subject");
    let owners = owners(&[("idp-subject", owner)]);
    for source in [
        Links {
            links: Vec::new(),
            owners: Mutex::new(Vec::new()),
            fail: true,
            leak: false,
        },
        Links {
            links: vec![test_link(Uuid::from_u128(2), Uuid::from_u128(3))],
            owners: Mutex::new(Vec::new()),
            fail: false,
            leak: true,
        },
    ] {
        let error = SuiteLinksTool::new(Arc::new(source), Arc::<Owners>::clone(&owners))
            .call(
                &principal,
                "list_suite_links",
                json!({}),
                Default::default(),
            )
            .await
            .expect_err("service");
        assert_eq!(error.code, "service_unavailable");
        assert_eq!(error.message, "Suite links are unavailable");
    }
}
