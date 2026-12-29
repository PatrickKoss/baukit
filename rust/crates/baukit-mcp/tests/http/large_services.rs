use super::*;

const HELD_BYTES: usize = 128 * 1024;

/// Keeps a large local across an await, as a tool with transactions and nested scopes does.
async fn hold_much() -> usize {
    let held = [1_u8; HELD_BYTES];
    tokio::task::yield_now().await;
    held.iter().copied().map(usize::from).sum()
}

struct LargeService;

impl ToolService for LargeService {
    fn tools(&self) -> Vec<ScopedTool> {
        IdentityTool.tools()
    }

    async fn call(
        &self,
        _principal: &Principal,
        _name: &str,
        _arguments: Value,
        _cancellation: baukit_mcp::CancellationToken,
    ) -> Result<Value, ToolError> {
        Ok(json!({"held": hold_much().await}))
    }
}

impl baukit_mcp::ResourceService for LargeService {
    fn list(&self) -> Vec<baukit_mcp::ScopedResource> {
        vec![baukit_mcp::ScopedResource {
            resource: baukit_mcp::Resource::new("product://large", "large"),
            permissions: &[IDENTITY_READ],
        }]
    }

    fn templates(&self) -> Vec<baukit_mcp::ScopedResourceTemplate> {
        Vec::new()
    }

    async fn read(
        &self,
        _principal: &Principal,
        uri: &str,
        _cancellation: baukit_mcp::CancellationToken,
    ) -> Result<Vec<baukit_mcp::ResourceContents>, baukit_mcp::CapabilityError> {
        let held = hold_much().await.to_string();
        Ok(vec![baukit_mcp::ResourceContents::text(held, uri)])
    }
}

impl baukit_mcp::PromptService for LargeService {
    fn list(&self) -> Vec<baukit_mcp::ScopedPrompt> {
        vec![baukit_mcp::ScopedPrompt {
            prompt: baukit_mcp::Prompt::new("large", Some("A large prompt"), None),
            permissions: &[IDENTITY_READ],
        }]
    }

    async fn get(
        &self,
        _principal: &Principal,
        _name: &str,
        _arguments: Value,
    ) -> Result<baukit_mcp::PromptResult, baukit_mcp::CapabilityError> {
        let held = hold_much().await.to_string();
        let message = baukit_mcp::PromptMessage::new_text(baukit_mcp::Role::User, held);
        Ok(baukit_mcp::PromptResult::new(vec![message]))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_service_that_holds_much_across_an_await_fits_the_stack_of_a_worker()
-> Result<(), Box<dyn Error>> {
    let issuer = MockOidcServer::start().await?;
    let config = config(&issuer);
    let claims = issuer
        .claims("alice", &config.resource_url, Duration::from_secs(300))?
        .claim("scope", "identity:read account:read");
    let token = issuer.mint(&claims)?;
    let services = McpServices::new(LargeService)
        .with_resources(LargeService)
        .with_prompts(LargeService);
    let app = router(
        config.clone(),
        verifier(&config).await?,
        services,
        Arc::new(InMemoryRateLimitStore::default()),
        Arc::new(JwtOnlyPolicy),
    )
    .await?;

    let (status, _, tool) = send(&app, Some(&token), call()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        tool["result"]["structuredContent"],
        json!({"held": HELD_BYTES})
    );
    let read = request("resources/read", &json!({"uri": "product://large"}));
    let (status, _, resource) = send(&app, Some(&token), read).await?;
    assert_eq!(status, StatusCode::OK);
    let text = &resource["result"]["contents"][0]["text"];
    assert_eq!(*text, HELD_BYTES.to_string());
    let get = request("prompts/get", &json!({"name": "large"}));
    let (status, _, prompt) = send(&app, Some(&token), get).await?;
    assert_eq!(status, StatusCode::OK);
    let text = &prompt["result"]["messages"][0]["content"]["text"];
    assert_eq!(*text, HELD_BYTES.to_string());
    Ok(())
}
