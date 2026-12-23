use super::*;

const METADATA: &str =
    "resource_metadata=\"https://mcp.example/.well-known/oauth-protected-resource\"";

struct ItemTools(Vec<ScopedTool>);

impl ToolService for ItemTools {
    fn tools(&self) -> Vec<ScopedTool> {
        self.0.clone()
    }

    async fn call(
        &self,
        _principal: &Principal,
        name: &str,
        _arguments: Value,
        _cancellation: baukit_mcp::CancellationToken,
    ) -> Result<Value, ToolError> {
        Ok(json!({"called": name}))
    }
}

fn tool(name: &str, scope: &str, read_only: bool) -> ScopedTool {
    ScopedTool {
        name: name.into(),
        description: name.into(),
        input_schema: json!({"type":"object"}),
        output_schema: None,
        required_scopes: vec![scope.into()],
        read_only,
        annotations: ToolAnnotations::default(),
    }
}

fn read_and_write() -> Vec<ScopedTool> {
    vec![
        tool("list_items", "items:read", true),
        tool("create_item", "items:write", false),
    ]
}

async fn items_app(config: &McpConfig, tools: Vec<ScopedTool>) -> Result<Router, Box<dyn Error>> {
    services_app(config, McpServices::new(ItemTools(tools))).await
}

async fn services_app(
    config: &McpConfig,
    services: McpServices<ItemTools>,
) -> Result<Router, Box<dyn Error>> {
    Ok(router(
        config.clone(),
        verifier(config).await?,
        services,
        InMemoryRateLimitStore::default(),
        JwtOnlyPolicy,
    )
    .await?)
}

async fn first_contact(app: &Router) -> Result<(String, Value), Box<dyn Error>> {
    let (status, headers, _) = send(app, None, list()).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let challenge = headers[header::WWW_AUTHENTICATE].to_str()?.to_owned();
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/.well-known/oauth-protected-resource")
                .header(header::HOST, "mcp.example")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let metadata: Value = serde_json::from_slice(&to_bytes(response.into_body(), 4096).await?)?;
    Ok((challenge, metadata))
}

async fn assert_first_contact(app: &Router, scopes: &[&str]) -> Result<(), Box<dyn Error>> {
    let (challenge, metadata) = first_contact(app).await?;
    assert_eq!(
        challenge,
        format!(
            "Bearer {METADATA}, error=\"invalid_token\", scope=\"{}\"",
            scopes.join(" ")
        )
    );
    assert_eq!(metadata["scopes_supported"], json!(scopes));
    Ok(())
}

#[tokio::test]
async fn first_contact_asks_for_read_scopes_and_a_write_call_names_its_own()
-> Result<(), Box<dyn Error>> {
    let issuer = MockOidcServer::start().await?;
    let config = config(&issuer);
    let app = items_app(&config, read_and_write()).await?;
    assert_first_contact(&app, &["items:read"]).await?;

    let claims = issuer.claims("alice", &config.resource_url, Duration::from_secs(300))?;
    let mut write = call();
    write["params"]["name"] = json!("create_item");
    let reader = issuer.mint(&claims.clone().claim("scope", "items:read"))?;
    let (status, headers, body) = send(&app, Some(&reader), write.clone()).await?;
    assert_insufficient_scope(status, &headers, &body, "scope=\"items:write\"")?;

    let writer = issuer.mint(&claims.claim("scope", "items:read items:write"))?;
    let (status, _, body) = send(&app, Some(&writer), write).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["result"]["structuredContent"]["called"], "create_item");
    Ok(())
}

#[tokio::test]
async fn a_read_only_hint_decides_over_the_read_only_field() -> Result<(), Box<dyn Error>> {
    let issuer = MockOidcServer::start().await?;
    let mut fetch = tool("fetch_page", "pages:fetch", true);
    fetch.annotations = ToolAnnotations::new().read_only(false);
    let app = items_app(
        &config(&issuer),
        vec![tool("list_items", "items:read", true), fetch],
    )
    .await?;
    assert_first_contact(&app, &["items:read"]).await
}

#[tokio::test]
async fn a_server_with_only_write_tools_names_their_scopes() -> Result<(), Box<dyn Error>> {
    let issuer = MockOidcServer::start().await?;
    let write = tool("create_item", "items:write", false);
    let app = items_app(&config(&issuer), vec![write]).await?;
    assert_first_contact(&app, &["items:write"]).await
}

#[tokio::test]
async fn configured_initial_scopes_replace_the_default() -> Result<(), Box<dyn Error>> {
    let issuer = MockOidcServer::start().await?;
    let config = config(&issuer);
    let services =
        McpServices::new(ItemTools(read_and_write())).with_initial_scopes(["items:write"]);
    let app = services_app(&config, services).await?;
    assert_first_contact(&app, &["items:write"]).await?;

    let services =
        McpServices::new(ItemTools(read_and_write())).with_initial_scopes(Vec::<String>::new());
    let app = services_app(&config, services).await?;
    let (challenge, metadata) = first_contact(&app).await?;
    assert_eq!(
        challenge,
        format!("Bearer {METADATA}, error=\"invalid_token\"")
    );
    assert_eq!(metadata.get("scopes_supported"), None);
    Ok(())
}

#[tokio::test]
async fn an_initial_scope_that_nothing_uses_fails_at_startup() -> Result<(), Box<dyn Error>> {
    let issuer = MockOidcServer::start().await?;
    let services =
        McpServices::new(ItemTools(read_and_write())).with_initial_scopes(["items:raed"]);
    let error = services_app(&config(&issuer), services)
        .await
        .expect_err("unused scope");
    assert!(error.to_string().contains("initial scopes"), "{error}");
    Ok(())
}

#[tokio::test]
async fn first_contact_names_the_scopes_every_token_must_carry() -> Result<(), Box<dyn Error>> {
    let issuer = MockOidcServer::start().await?;
    let mut config = config(&issuer);
    config.required_scopes = vec!["items:write".into()];
    let app = items_app(&config, read_and_write()).await?;
    assert_first_contact(&app, &["items:read", "items:write"]).await
}
