use std::collections::{BTreeMap, BTreeSet};

use baukit_auth::{
    access::Caller,
    ask_first::AskFirstChange,
    chosen_objects::{CheckedObjects, ResourcesChange},
    client_grant::{
        ClientGrant, ClientGrantChange, ClientGrantService, ClientGrantStoreError, GrantCheck,
        GrantOwner, GrantOwnerError, GrantRequired, LimitChange, ManageUrl,
    },
    pending_action::{ApprovalRequired, NewPendingAction},
};
use baukit_mcp::{AuthenticationPolicy, CancellationToken, ClientGrantPolicy};
use baukit_test::{
    InMemoryClientGrantStore, InMemorySelectableObjects, TraceCapture, assert_failure_logged_once,
    rejected_value_error,
};
use uuid::Uuid;

use super::*;

const MANAGE: &str = "https://app.example/settings/agents";
const EVERY_SCOPE: &str = "identity:read account:read items:read learning:read";

struct Accounts(Result<Option<Uuid>, GrantOwnerError>);

impl GrantOwner for Accounts {
    async fn owner_of(
        &self,
        _principal: &baukit_mcp::VerifiedPrincipal,
    ) -> Result<Option<Uuid>, GrantOwnerError> {
        self.0.clone()
    }
}

struct World {
    issuer: MockOidcServer,
    store: Arc<InMemoryClientGrantStore>,
    owner_id: Uuid,
}

impl World {
    async fn new() -> Result<Self, Box<dyn Error>> {
        Ok(Self {
            issuer: MockOidcServer::start().await?,
            store: Arc::new(InMemoryClientGrantStore::new()),
            owner_id: Uuid::now_v7(),
        })
    }

    fn grants(&self) -> ClientGrantService<InMemoryClientGrantStore> {
        ClientGrantService::new(Arc::clone(&self.store), &[IDENTITY_READ]).expect("read permission")
    }

    fn policy<P: AuthenticationPolicy>(
        &self,
        inner: P,
        account: Result<Option<Uuid>, GrantOwnerError>,
    ) -> impl AuthenticationPolicy {
        let manage_url = ManageUrl::new(MANAGE).expect("settings page");
        let check = GrantCheck::new(self.grants(), Arc::new(Accounts(account)), manage_url);
        ClientGrantPolicy::new(inner, check)
    }

    async fn app(&self, policy: impl AuthenticationPolicy) -> Result<Router, Box<dyn Error>> {
        let config = config(&self.issuer);
        let services = McpServices::new(Arc::new(IdentityTool))
            .with_resources(Arc::new(support::Catalog::default()))
            .with_prompts(Arc::new(support::Recommendations::default()));
        Ok(router(
            config.clone(),
            verifier(&config).await?,
            services,
            Arc::new(InMemoryRateLimitStore::default()),
            Arc::new(policy),
        )
        .await?)
    }

    async fn own_app(&self) -> Result<Router, Box<dyn Error>> {
        self.app(self.policy(JwtOnlyPolicy, Ok(Some(self.owner_id))))
            .await
    }

    fn token(&self, scope: &str, client: Option<&str>) -> Result<String, Box<dyn Error>> {
        let audience = &config(&self.issuer).resource_url;
        let mut claims = self
            .issuer
            .claims("alice", audience, Duration::from_secs(300))?
            .claim("scope", scope);
        if let Some(client) = client {
            claims = claims.claim("azp", client);
        }
        Ok(self.issuer.mint(&claims)?)
    }

    async fn grant(&self) -> Result<Option<ClientGrant>, Box<dyn Error>> {
        Ok(self.grants().list_for_owner(self.owner_id).await?.pop())
    }

    async fn allow(&self, permissions: &[Permission]) -> Result<(), Box<dyn Error>> {
        let grant = self.grant().await?.ok_or("the client has a grant")?;
        let change = ClientGrantChange {
            label: None,
            permissions: permissions
                .iter()
                .map(|permission| permission.as_str().to_owned())
                .collect(),
            expires_at: grant.expires_at,
            ask_first: AskFirstChange::keep(),
            write_limit_per_day: LimitChange::Keep,
            spend_limit_per_day: LimitChange::Keep,
            resources: ResourcesChange::keep(),
        };
        self.grants()
            .change(self.owner_id, grant.id, change)
            .await?;
        Ok(())
    }
}

fn assert_no_challenge(headers: &http::HeaderMap) {
    assert!(!headers.contains_key(header::WWW_AUTHENTICATE));
}

fn assert_names_the_way_out(message: &Value) {
    let message = message.as_str().expect("message");
    assert!(message.contains(MANAGE), "{message}");
    assert!(
        message.contains("Signing in again does not help"),
        "{message}"
    );
}

#[tokio::test]
async fn a_tool_that_the_user_did_not_allow_names_the_settings_page() -> Result<(), Box<dyn Error>>
{
    let world = World::new().await?;
    let app = world.own_app().await?;
    let token = world.token(EVERY_SCOPE, Some("assistant"))?;
    let (_, _, listed) = send(&app, Some(&token), list()).await?;
    assert_eq!(tool_names(&listed)?, Vec::<&str>::new());

    let (status, headers, body) = send(&app, Some(&token), call()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_no_challenge(&headers);
    let result = &body["result"];
    assert_eq!(result["isError"], true);
    let denial = &result["structuredContent"];
    assert_eq!(denial["code"], "grant_required");
    assert_eq!(denial["missing"], json!(["account:read"]));
    assert_eq!(denial["manageUrl"], MANAGE);
    assert_names_the_way_out(&denial["message"]);
    let text = result["content"][0]["text"].as_str().ok_or("text")?;
    assert!(text.contains("account:read"), "{text}");
    assert!(!body.to_string().contains("insufficient_scope"));

    world.allow(&[IDENTITY_READ, ACCOUNT_READ]).await?;
    let (_, _, listed) = send(&app, Some(&token), list()).await?;
    assert_eq!(tool_names(&listed)?, ["identity"]);
    let (_, _, body) = send(&app, Some(&token), call()).await?;
    assert_eq!(
        body["result"]["structuredContent"]["scopes"],
        json!(["account:read", "identity:read"])
    );
    Ok(())
}

#[tokio::test]
async fn resources_and_prompts_ask_for_the_grant_too() -> Result<(), Box<dyn Error>> {
    let world = World::new().await?;
    let app = world.own_app().await?;
    let token = world.token(EVERY_SCOPE, Some("assistant"))?;
    for (method, params, missing) in [
        (
            "resources/read",
            json!({"uri":"product://items/42"}),
            "items:read",
        ),
        (
            "prompts/get",
            json!({"name":"next-steps","arguments":{"language":"de"}}),
            "learning:read",
        ),
    ] {
        let (_, headers, body) = send(&app, Some(&token), request(method, &params)).await?;
        assert_no_challenge(&headers);
        assert_eq!(body["error"]["message"], "grant_required", "{method}");
        assert_eq!(body["error"]["data"]["missing"], json!([missing]));
        assert_eq!(body["error"]["data"]["manageUrl"], MANAGE);
    }
    Ok(())
}

#[tokio::test]
async fn a_scope_that_only_the_token_lacks_still_asks_for_a_new_sign_in()
-> Result<(), Box<dyn Error>> {
    let world = World::new().await?;
    let app = world.own_app().await?;
    let narrow = world.token("identity:read", Some("assistant"))?;
    let (_, _, body) = send(&app, Some(&narrow), call()).await?;
    assert_eq!(
        body["result"]["structuredContent"]["missing"],
        json!(["account:read"])
    );
    world.allow(&[IDENTITY_READ, ACCOUNT_READ]).await?;
    let (status, headers, body) = send(&app, Some(&narrow), call()).await?;
    assert_insufficient_scope(status, &headers, &body, "account:read")
}

#[tokio::test]
async fn a_scope_that_the_inner_policy_takes_away_is_gone_for_the_caller_too()
-> Result<(), Box<dyn Error>> {
    let world = World::new().await?;
    let account = Ok(Some(world.owner_id));
    let token = world.token(EVERY_SCOPE, Some("assistant"))?;
    send(&world.own_app().await?, Some(&token), list()).await?;
    world.allow(&[IDENTITY_READ, ACCOUNT_READ]).await?;

    let inner = || ProductPolicy {
        denial: None,
        scopes: vec!["identity:read".into()],
        calls: Default::default(),
    };
    let app = world.app(world.policy(inner(), account.clone())).await?;
    let (status, headers, body) = send(&app, Some(&token), call()).await?;
    assert_insufficient_scope(status, &headers, &body, "account:read")?;

    let verified = baukit_mcp::VerifiedPrincipal::new("alice")
        .with_client(world.issuer.issuer(), "assistant")
        .with_scopes(["identity:read", "account:read"]);
    let narrowed = world
        .policy(inner(), account.clone())
        .authenticate(&verified, "token")
        .await?;
    let narrowed_later = world
        .policy(JwtOnlyPolicy, account)
        .authenticate(&verified, "token")
        .await?
        .with_scopes(["identity:read".to_owned()]);
    for principal in [narrowed, narrowed_later] {
        let caller = principal.caller().ok_or("caller")?;
        assert!(caller.may(IDENTITY_READ));
        assert!(!caller.may(ACCOUNT_READ));
        assert_eq!(caller.grant_required(&[ACCOUNT_READ]), None);
    }
    Ok(())
}

#[tokio::test]
async fn a_revoked_or_unnamed_client_is_refused_before_dispatch() -> Result<(), Box<dyn Error>> {
    let world = World::new().await?;
    let app = world.own_app().await?;
    let named = world.token(EVERY_SCOPE, Some("assistant"))?;
    send(&app, Some(&named), list()).await?;
    let grant = world.grant().await?.ok_or("the client has a grant")?;
    world.grants().revoke(world.owner_id, grant.id).await?;
    for token in [named, world.token(EVERY_SCOPE, None)?] {
        for message in [list(), call()] {
            let (status, headers, body) = send(&app, Some(&token), message).await?;
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert_no_challenge(&headers);
            assert_eq!(headers[header::CACHE_CONTROL], "no-store");
            assert_eq!(body["error"], "grant_required");
            assert_eq!(body["manageUrl"], MANAGE);
            assert_names_the_way_out(&body["message"]);
        }
    }
    Ok(())
}

#[tokio::test]
async fn an_unknown_account_and_an_outage_keep_their_answers() -> Result<(), Box<dyn Error>> {
    let world = World::new().await?;
    let token = world.token(EVERY_SCOPE, Some("assistant"))?;
    let down = GrantOwnerError::new("down");
    for (account, expected) in [
        (Ok(None), StatusCode::UNAUTHORIZED),
        (Err(down), StatusCode::SERVICE_UNAVAILABLE),
    ] {
        let app = world.app(world.policy(JwtOnlyPolicy, account)).await?;
        assert_eq!(send(&app, Some(&token), list()).await?.0, expected);
    }
    let value = "a private note";
    world
        .store
        .fail_with(ClientGrantStoreError::new(rejected_value_error(value)));
    let app = world.own_app().await?;
    let capture = TraceCapture::install();
    let (status, _, _) = send(&app, Some(&token), list()).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_failure_logged_once(&capture, value);
    Ok(())
}

#[tokio::test]
async fn a_token_that_the_inner_policy_refuses_leaves_no_grant() -> Result<(), Box<dyn Error>> {
    let world = World::new().await?;
    let inner = ProductPolicy {
        denial: Some(PolicyDenial::Inactive),
        scopes: vec![],
        calls: Default::default(),
    };
    let app = world
        .app(world.policy(inner, Ok(Some(world.owner_id))))
        .await?;
    let token = world.token(EVERY_SCOPE, Some("assistant"))?;
    assert_eq!(
        send(&app, Some(&token), list()).await?.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(world.grant().await?, None);
    Ok(())
}

#[tokio::test]
async fn a_handler_gets_the_caller_and_can_answer_with_its_denial() -> Result<(), Box<dyn Error>> {
    let world = World::new().await?;
    let verified = baukit_mcp::VerifiedPrincipal::new("alice")
        .with_client("https://id.example", "assistant")
        .with_scopes(["identity:read", "account:read"]);
    let policy = world.policy(JwtOnlyPolicy, Ok(Some(world.owner_id)));
    let principal = policy.authenticate(&verified, "token").await?;
    let caller: &Caller = principal.caller().ok_or("caller")?;
    let grant = world.grant().await?.ok_or("the client has a grant")?;
    assert_eq!(
        serde_json::to_value(caller.via())?,
        json!({"kind": "oauth_client", "id": grant.id})
    );
    let denial: GrantRequired = caller
        .grant_required(&[ACCOUNT_READ])
        .ok_or("the user did not allow it")?;
    assert_eq!(denial.missing(), ["account:read"]);
    assert_eq!(ToolError::from(denial).code, "grant_required");
    Ok(())
}

const ITEMS_DELETE: Permission = Permission::new("items:delete").askable();

struct DeleteTools;

impl ToolService for DeleteTools {
    fn tools(&self) -> Vec<ScopedTool> {
        [("ask_to_delete", true), ("delete_now", false)]
            .map(|(name, asks_first)| ScopedTool {
                name: name.to_owned(),
                description: "Delete an item".to_owned(),
                input_schema: json!({"type":"object","additionalProperties":false}),
                output_schema: None,
                permissions: &[ITEMS_DELETE],
                asks_first,
                selects: false,
                annotations: Default::default(),
            })
            .into()
    }

    async fn call(
        &self,
        principal: &Principal,
        _name: &str,
        _arguments: Value,
        _cancellation: CancellationToken,
    ) -> Result<Value, ToolError> {
        let caller = principal
            .caller()
            .ok_or_else(|| ToolError::new("internal", "no caller"))?;
        if !caller.asks_first(ITEMS_DELETE) {
            return Ok(json!({"deleted": true, "needed": caller.needed()}));
        }
        let action = NewPendingAction::new(
            Uuid::nil(),
            caller,
            "item.delete",
            &[ITEMS_DELETE],
            json!({"itemId": "a"}),
        )
        .map_err(|error| ToolError::new("internal", error.to_string()))?
        .into_action(Uuid::from_u128(5), jiff::Timestamp::UNIX_EPOCH);
        Err(ApprovalRequired::new(&action, caller).into())
    }
}

#[tokio::test]
async fn a_tool_asks_the_user_first_or_refuses() -> Result<(), Box<dyn Error>> {
    let world = World::new().await?;
    let config = config(&world.issuer);
    let app = router(
        config.clone(),
        verifier(&config).await?,
        McpServices::new(Arc::new(DeleteTools)),
        Arc::new(InMemoryRateLimitStore::default()),
        Arc::new(world.policy(JwtOnlyPolicy, Ok(Some(world.owner_id)))),
    )
    .await?;
    let token = world.token("items:delete", Some("assistant"))?;
    send(&app, Some(&token), list()).await?;
    let grant = world.grant().await?.ok_or("the client has a grant")?;
    let change = |ask_first| ClientGrantChange {
        label: None,
        permissions: BTreeSet::from(["items:delete".to_owned()]),
        expires_at: grant.expires_at,
        ask_first,
        write_limit_per_day: LimitChange::Keep,
        spend_limit_per_day: LimitChange::Keep,
        resources: ResourcesChange::keep(),
    };
    let grants = world.grants().with_ask_first(&[ITEMS_DELETE]);
    let run = |name: &str| request("tools/call", &json!({"name": name, "arguments": {}}));

    let asking = AskFirstChange::set(["items:delete"]);
    grants
        .change(world.owner_id, grant.id, change(asking))
        .await?;
    let (_, _, body) = send(&app, Some(&token), run("ask_to_delete")).await?;
    assert_eq!(body["result"]["isError"], true);
    let answer = &body["result"]["structuredContent"];
    assert_eq!(answer["code"], "approval_required");
    assert_eq!(answer["actionId"], json!(Uuid::from_u128(5)));
    assert_eq!(answer["expiresAt"], "1970-01-02T00:00:00Z");
    assert_eq!(answer["manageUrl"], MANAGE);
    let (_, _, body) = send(&app, Some(&token), run("delete_now")).await?;
    let refused = &body["result"]["structuredContent"];
    assert_eq!(refused["code"], "must_ask_first");
    assert_eq!(refused["manageUrl"], MANAGE);

    let trusted = AskFirstChange::set(Vec::<String>::new());
    grants
        .change(world.owner_id, grant.id, change(trusted))
        .await?;
    for name in ["ask_to_delete", "delete_now"] {
        let (_, _, body) = send(&app, Some(&token), run(name)).await?;
        assert_eq!(
            body["result"]["structuredContent"],
            json!({"deleted": true, "needed": ["items:delete"]})
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_api_token_that_must_ask_runs_no_tool_without_a_grant_check()
-> Result<(), Box<dyn Error>> {
    use baukit_auth::{ApiTokenService, ApiTokenVerifier};

    let issuer = MockOidcServer::start().await?;
    let config = config(&issuer);
    let tokens = ApiTokenService::new(Arc::new(InMemoryApiTokenStore::new()))
        .with_ask_first(&[ITEMS_DELETE]);
    let app = router(
        config.clone(),
        Arc::new(ApiTokenVerifier::new(
            tokens.clone(),
            verifier(&config).await?,
        )),
        McpServices::new(Arc::new(DeleteTools)),
        Arc::new(InMemoryRateLimitStore::default()),
        Arc::new(JwtOnlyPolicy),
    )
    .await?;
    let owner = API_TOKEN_OWNER.parse()?;
    let request = api_token_request("script", &["items:delete"]);
    let asking = request.clone().with_ask_first(["items:delete"]);
    let asking = tokens.issue(owner, asking).await?.secret;
    let trusted = request.with_ask_first(Vec::<String>::new());
    let trusted = tokens.issue(owner, trusted).await?.secret;
    for name in ["ask_to_delete", "delete_now"] {
        let run = request_tool(name);
        let (_, _, body) = send(&app, Some(&asking), run.clone()).await?;
        assert_eq!(
            body["result"]["structuredContent"]["code"],
            "must_ask_first"
        );
        let (_, _, body) = send(&app, Some(&trusted), run).await?;
        assert_eq!(body["result"]["structuredContent"]["code"], "internal");
    }
    Ok(())
}

fn request_tool(name: &str) -> Value {
    request("tools/call", &json!({"name": name, "arguments": {}}))
}

const NOTES_READ: Permission = Permission::new("notes:read").within("notebook");

struct NoteTools {
    notebooks: Vec<Uuid>,
}

impl ToolService for NoteTools {
    fn tools(&self) -> Vec<ScopedTool> {
        [("notes_list", true), ("notes_count", false)]
            .map(|(name, selects)| ScopedTool {
                name: name.to_owned(),
                description: "Read notes".to_owned(),
                input_schema: json!({"type":"object","additionalProperties":false}),
                output_schema: None,
                permissions: &[NOTES_READ],
                asks_first: false,
                selects,
                annotations: Default::default(),
            })
            .into()
    }

    async fn call(
        &self,
        principal: &Principal,
        _name: &str,
        _arguments: Value,
        _cancellation: CancellationToken,
    ) -> Result<Value, ToolError> {
        let selection = principal.selection(NOTES_READ);
        let notebooks: Vec<_> = self
            .notebooks
            .iter()
            .filter(|notebook| selection.allows(**notebook))
            .collect();
        Ok(json!({ "notebooks": notebooks }))
    }
}

async fn run_note_tool(app: &Router, token: &str, name: &str) -> Result<Value, Box<dyn Error>> {
    let call = request("tools/call", &json!({"name": name, "arguments": {}}));
    let (_, _, body) = send(app, Some(token), call).await?;
    Ok(body["result"]["structuredContent"].clone())
}

async fn note_app(
    world: &World,
    notebooks: Vec<Uuid>,
    policy: impl AuthenticationPolicy,
) -> Result<Router, Box<dyn Error>> {
    let config = config(&world.issuer);
    Ok(router(
        config.clone(),
        verifier(&config).await?,
        McpServices::new(Arc::new(NoteTools { notebooks })),
        Arc::new(InMemoryRateLimitStore::default()),
        Arc::new(policy),
    )
    .await?)
}

async fn chosen_notebook(owner_id: Uuid) -> Result<(Uuid, CheckedObjects), Box<dyn Error>> {
    let notebooks = InMemorySelectableObjects::new();
    let id = notebooks.insert(owner_id, "notebook", "Work");
    let wanted = BTreeMap::from([("notebook".to_owned(), vec![id])]);
    let checked = CheckedObjects::check(&notebooks, owner_id, wanted).await?;
    Ok((id, checked))
}

#[tokio::test]
async fn a_client_with_a_chosen_notebook_uses_only_the_tools_that_select()
-> Result<(), Box<dyn Error>> {
    let world = World::new().await?;
    let (work, checked) = chosen_notebook(world.owner_id).await?;
    let diary = Uuid::now_v7();
    let app = note_app(
        &world,
        vec![work, diary],
        world.policy(JwtOnlyPolicy, Ok(Some(world.owner_id))),
    )
    .await?;
    let token = world.token("notes:read", Some("assistant"))?;
    send(&app, Some(&token), list()).await?;
    let grant = world.grant().await?.ok_or("the client has a grant")?;
    let change = |resources| ClientGrantChange {
        label: None,
        permissions: BTreeSet::from(["notes:read".to_owned()]),
        expires_at: grant.expires_at,
        ask_first: AskFirstChange::keep(),
        write_limit_per_day: LimitChange::Keep,
        spend_limit_per_day: LimitChange::Keep,
        resources,
    };
    let grants = world.grants().with_chosen_objects(&[NOTES_READ]);

    grants
        .change(world.owner_id, grant.id, change(ResourcesChange::every()))
        .await?;
    let (_, _, listed) = send(&app, Some(&token), list()).await?;
    assert_eq!(tool_names(&listed)?, ["notes_list", "notes_count"]);
    for name in ["notes_list", "notes_count"] {
        assert_eq!(
            run_note_tool(&app, &token, name).await?,
            json!({"notebooks": [work, diary]})
        );
    }

    let only_work = ResourcesChange::set(checked);
    grants
        .change(world.owner_id, grant.id, change(only_work))
        .await?;
    let (_, _, listed) = send(&app, Some(&token), list()).await?;
    assert_eq!(tool_names(&listed)?, ["notes_list"]);
    assert_eq!(
        run_note_tool(&app, &token, "notes_list").await?,
        json!({"notebooks": [work]})
    );
    let refused = run_note_tool(&app, &token, "notes_count").await?;
    assert_eq!(refused["code"], "selection_unsupported");
    assert_eq!(refused["permissions"], json!(["notes:read"]));
    assert_eq!(refused["manageUrl"], MANAGE);
    Ok(())
}

#[tokio::test]
async fn resources_and_prompts_are_closed_to_a_client_with_chosen_objects()
-> Result<(), Box<dyn Error>> {
    let world = World::new().await?;
    let app = world.own_app().await?;
    let token = world.token(EVERY_SCOPE, Some("assistant"))?;
    send(&app, Some(&token), list()).await?;
    let grant = world.grant().await?.ok_or("the client has a grant")?;
    let (_, checked) = chosen_notebook(world.owner_id).await?;
    let allowed = ["notes:read", "items:read", "learning:read"];
    let change = ClientGrantChange {
        label: None,
        permissions: allowed.map(str::to_owned).into(),
        expires_at: grant.expires_at,
        ask_first: AskFirstChange::keep(),
        write_limit_per_day: LimitChange::Keep,
        spend_limit_per_day: LimitChange::Keep,
        resources: ResourcesChange::set(checked),
    };
    world
        .grants()
        .with_chosen_objects(&[NOTES_READ])
        .change(world.owner_id, grant.id, change)
        .await?;
    for (method, listed, params) in [
        (
            "resources/read",
            "resources",
            json!({"uri":"product://items/42"}),
        ),
        (
            "prompts/get",
            "prompts",
            json!({"name":"next-steps","arguments":{"language":"de"}}),
        ),
    ] {
        let (_, _, body) = send(&app, Some(&token), request(method, &params)).await?;
        assert_eq!(
            body["error"]["message"], "selection_unsupported",
            "{method}"
        );
        assert_eq!(body["error"]["data"]["manageUrl"], MANAGE);
        let list = request(&format!("{listed}/list"), &json!({}));
        let (_, _, body) = send(&app, Some(&token), list).await?;
        assert_eq!(body["result"][listed], json!([]));
    }
    Ok(())
}
