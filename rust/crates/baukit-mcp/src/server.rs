use baukit_core::clock::{Clock as _, SystemClock};
use std::{borrow::Cow, collections::BTreeSet, future::Future, sync::Arc};

use baukit_auth::{
    access::{Action, Permission},
    ask_first::MUST_ASK_FIRST_CODE,
    chosen_objects::SELECTION_UNSUPPORTED_CODE,
    client_grant::GRANT_REQUIRED_CODE,
};
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    model::{
        CacheScope, CallToolRequestParams, CallToolResponse, CallToolResult, Implementation,
        ListToolsResult, PaginatedRequestParams, ProtocolVersion, ServerCapabilities, ServerConfig,
        Tool, ToolAnnotations,
    },
    service::RequestContext,
};
use serde_json::{Value, json};
use tracing::Instrument as _;

use crate::capabilities::{
    ScopedPrompt, ScopedResource, ScopedResourceTemplate, template_matches, validate_permissions,
    validate_prompts, validate_resources,
};
use crate::client_grant::{
    denial_content, grant_required, must_ask_first, must_ask_first_content, selection_unsupported,
    selection_unsupported_content,
};
use crate::tool_metrics::{self, ToolOutcome};
use crate::{
    CancellationToken, McpConfig, McpConfigError, McpServices, Principal, PromptService,
    ResourceService,
};

const MAX_TOOL_NAME_BYTES: usize = 128;

/// A product tool and the permissions a caller needs for it.
#[derive(Clone, Debug)]
pub struct ScopedTool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub output_schema: Option<Value>,
    /// The caller needs all of them. Each one is also the OAuth scope of the same name.
    pub permissions: &'static [Permission],
    /// The tool stores a pending action when
    /// [`Caller::asks_first`](baukit_auth::access::Caller::asks_first), and answers with the
    /// [`ApprovalRequired`](baukit_auth::pending_action::ApprovalRequired) as its error. The server
    /// refuses such a caller with `must_ask_first` on a tool that says `false`, and on every tool
    /// when the policy read no grant, because [`Principal::caller`] is then `None`.
    pub asks_first: bool,
    /// The tool filters its objects by [`Principal::selection`]. The server hides a tool that says
    /// `false` from a credential that the user limited to chosen objects, and refuses it with
    /// `selection_unsupported`. A tool that says `true` needs permissions that are
    /// [`within`](Permission::within) an object type.
    pub selects: bool,
    /// Hints that replace the ones from the actions of `permissions`.
    ///
    /// Without them, `readOnlyHint` is true when every action is `read`, `destructiveHint` when one
    /// is `delete`, and `openWorldHint` when one is `send` or `fetch`. The router refuses
    /// `readOnlyHint` true on a tool with any action but `read`.
    pub annotations: ToolAnnotations,
}

/// Product service port with verified identity, JSON arguments and request cancellation.
pub trait ToolService: Send + Sync + 'static {
    fn tools(&self) -> Vec<ScopedTool>;
    fn call(
        &self,
        principal: &Principal,
        name: &str,
        arguments: Value,
        cancellation: CancellationToken,
    ) -> impl Future<Output = Result<Value, ToolError>> + Send;
}

impl<T: ToolService> ToolService for Arc<T> {
    fn tools(&self) -> Vec<ScopedTool> {
        T::tools(self)
    }

    fn call(
        &self,
        principal: &Principal,
        name: &str,
        arguments: Value,
        cancellation: CancellationToken,
    ) -> impl Future<Output = Result<Value, ToolError>> + Send {
        T::call(self, principal, name, arguments, cancellation)
    }
}

/// Safe error returned to clients. Keep database and provider errors private.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct ToolError {
    pub code: String,
    pub message: String,
    content: ErrorContent,
}

#[derive(Debug)]
enum ErrorContent {
    Default,
    Structured(Value),
    TextOnly,
}

impl ToolError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            content: ErrorContent::Default,
        }
    }

    /// Replaces the default {code,message} payload. The message is the text content.
    #[must_use]
    pub fn with_structured_content(mut self, value: Value) -> Self {
        self.content = ErrorContent::Structured(value);
        self
    }

    /// Returns an isError result with text content and no structured content.
    #[must_use]
    pub fn text_only(mut self) -> Self {
        self.content = ErrorContent::TextOnly;
        self
    }

    pub(crate) fn into_result(self) -> CallToolResult {
        let mut result = match self.content {
            ErrorContent::Default => {
                return CallToolResult::structured_error(
                    json!({"code":self.code,"message":self.message}),
                );
            }
            ErrorContent::Structured(value) => CallToolResult::structured_error(value),
            ErrorContent::TextOnly => CallToolResult::error(Vec::new()),
        };
        result.content = vec![rmcp::model::ContentBlock::text(self.message)];
        result
    }
}

/// Definitions fixed at registration, shared by the transport and the security layer.
pub(crate) struct Catalog {
    pub requests: crate::cancellation::ActiveRequests,
    pub server_info: Implementation,
    pub instructions: Option<String>,
    pub success_text_prefix: Option<String>,
    pub definitions: Vec<ScopedTool>,
    pub protocol_tools: Vec<Tool>,
    pub resource_definitions: Vec<ScopedResource>,
    pub templates: Vec<ScopedResourceTemplate>,
    pub prompt_definitions: Vec<ScopedPrompt>,
}

pub(crate) struct RegisteredServices<T, R, P> {
    pub catalog: Arc<Catalog>,
    pub service: T,
    pub resources: Option<R>,
    pub prompts: Option<P>,
}

impl<T: ToolService, R: ResourceService, P: PromptService> RegisteredServices<T, R, P> {
    pub fn new(services: McpServices<T, R, P>) -> Result<Self, McpConfigError> {
        let McpServices {
            tools: service,
            server_info,
            instructions,
            success_text_prefix,
            tool_labels,
            resources,
            prompts,
        } = services;
        let definitions = service.tools();
        let protocol_tools = compile_tools(&definitions, tool_labels.as_ref())?;
        crate::tool_metrics::register(&definitions);
        let resource_definitions = resources.as_ref().map_or_else(Vec::new, |s| s.list());
        let templates = resources.as_ref().map_or_else(Vec::new, |s| s.templates());
        validate_resources(&resource_definitions, &templates)?;
        let prompt_definitions = prompts.as_ref().map_or_else(Vec::new, |s| s.list());
        validate_prompts(&prompt_definitions)?;
        let catalog = Arc::new(Catalog {
            requests: Default::default(),
            server_info,
            instructions,
            success_text_prefix,
            resource_definitions,
            templates,
            prompt_definitions,
            definitions,
            protocol_tools,
        });
        Ok(Self {
            catalog,
            service,
            resources,
            prompts,
        })
    }
}

impl Catalog {
    /// The scopes a client learns about before it has a token.
    pub fn initial_scopes(&self, config: &McpConfig) -> Vec<String> {
        let tools = self.definitions.iter().map(|tool| tool.permissions);
        let resources = self.resource_definitions.iter().map(|r| r.permissions);
        let templates = self.templates.iter().map(|t| t.permissions);
        let prompts = self.prompt_definitions.iter().map(|p| p.permissions);
        let on_by_default = tools
            .chain(resources)
            .chain(templates)
            .chain(prompts)
            .flatten()
            .filter(|permission| permission.is_on_by_default())
            .map(|permission| permission.as_str());
        let required = config
            .required_scopes
            .iter()
            .map(String::as_str)
            .filter(|scope| valid_scope(scope));
        let initial: BTreeSet<_> = on_by_default.chain(required).collect();
        initial.into_iter().map(str::to_owned).collect()
    }

    pub fn required_scopes(&self, message: &Value) -> Option<Vec<&'static str>> {
        match message.get("method")?.as_str()? {
            "tools/call" => self
                .tool(message.pointer("/params/name")?.as_str()?)
                .map(|tool| scopes(tool.permissions)),
            "resources/read" => self.resource_scopes(message.pointer("/params/uri")?.as_str()?),
            "prompts/get" => {
                let name = message.pointer("/params/name")?.as_str()?;
                self.prompt_definitions
                    .iter()
                    .find(|definition| definition.prompt.name == name)
                    .map(|definition| scopes(definition.permissions))
            }
            _ => None,
        }
    }

    fn resource_scopes(&self, uri: &str) -> Option<Vec<&'static str>> {
        let scopes = self
            .resource_definitions
            .iter()
            .filter(|resource| resource.resource.uri == uri)
            .map(|resource| resource.permissions)
            .chain(
                self.templates
                    .iter()
                    .filter(|template| template_matches(&template.template.uri_template, uri))
                    .map(|template| template.permissions),
            )
            .flatten()
            .map(|permission| permission.as_str())
            .collect::<BTreeSet<_>>();
        (!scopes.is_empty()).then(|| scopes.into_iter().collect())
    }

    pub fn tool(&self, name: &str) -> Option<&ScopedTool> {
        self.definitions.iter().find(|tool| tool.name == name)
    }
}

pub(crate) fn valid_scope(scope: &str) -> bool {
    !scope.is_empty()
        && scope
            .bytes()
            .all(|byte| matches!(byte, 0x21 | 0x23..=0x5b | 0x5d..=0x7e))
}

fn compile_tools(
    definitions: &[ScopedTool],
    labels: Option<&crate::ToolLabels>,
) -> Result<Vec<Tool>, McpConfigError> {
    let mut names = BTreeSet::new();
    let mut protocol_tools = Vec::new();
    for definition in definitions {
        if definition.name.is_empty()
            || definition.name.len() > MAX_TOOL_NAME_BYTES
            || !names.insert(&definition.name)
        {
            return Err(McpConfigError::Invalid(
                "tool names must be nonempty, unique, and at most 128 bytes",
            ));
        }
        validate_permissions(definition.permissions)?;
        if definition.annotations.read_only_hint == Some(true) && !only_reads(definition) {
            return Err(McpConfigError::Invalid(
                "a tool with a permission other than read cannot have readOnlyHint true",
            ));
        }
        if definition.selects
            && definition
                .permissions
                .iter()
                .any(|permission| permission.object_type().is_none())
        {
            return Err(McpConfigError::Invalid(
                "a tool that selects objects needs permissions within an object type",
            ));
        }
        let schema = definition
            .input_schema
            .as_object()
            .ok_or(McpConfigError::Invalid(
                "tool input schema must be an object",
            ))?;
        let mut tool = Tool::new(
            definition.name.clone(),
            definition.description.clone(),
            Arc::new(schema.clone()),
        )
        .with_annotations(tool_annotations(definition));
        if let Some(output) = &definition.output_schema {
            let schema = output.as_object().ok_or(McpConfigError::Invalid(
                "tool output schema must be an object",
            ))?;
            tool.output_schema = Some(Arc::new(schema.clone()));
        }
        protocol_tools.push(tool);
    }
    if let Some(labels) = labels {
        labels.apply(&mut protocol_tools)?;
    }
    Ok(protocol_tools)
}

fn only_reads(definition: &ScopedTool) -> bool {
    definition
        .permissions
        .iter()
        .all(|permission| permission.action() == Some(Action::Read))
}

fn tool_annotations(definition: &ScopedTool) -> ToolAnnotations {
    let has = |action| {
        definition
            .permissions
            .iter()
            .any(|permission| permission.action() == Some(action))
    };
    let mut annotations = definition.annotations.clone();
    annotations
        .read_only_hint
        .get_or_insert_with(|| only_reads(definition));
    annotations
        .destructive_hint
        .get_or_insert_with(|| has(Action::Delete));
    annotations
        .open_world_hint
        .get_or_insert_with(|| has(Action::Send) || has(Action::Fetch));
    annotations
}

/// Names the permissions as OAuth scopes.
pub(crate) fn scopes(permissions: &[Permission]) -> Vec<&'static str> {
    permissions
        .iter()
        .map(|permission| permission.as_str())
        .collect()
}

/// Exports protocol schemas and permissions for drift checks.
///
/// It cannot know the labels of [`McpServices::with_tool_labels`].
/// [`service_schema`](crate::service_schema) exports them.
///
/// # Errors
///
/// [`McpConfigError::Invalid`] when a tool name is empty, duplicated or over 128 bytes, its
/// permissions are empty, malformed or wrongly on by default, `readOnlyHint` is true on a tool that
/// does more than read, or its input or output schema is not a JSON object.
pub fn tool_schema(definitions: &[ScopedTool]) -> Result<Value, McpConfigError> {
    labelled_tool_schema(definitions, None)
}

pub(crate) fn labelled_tool_schema(
    definitions: &[ScopedTool],
    labels: Option<&crate::ToolLabels>,
) -> Result<Value, McpConfigError> {
    Ok(
        json!({"tools": compile_tools(definitions, labels)?, "scopes": definitions.iter().map(|tool| (&tool.name, scopes(tool.permissions))).collect::<std::collections::BTreeMap<_, _>>()}),
    )
}

pub(crate) struct ProductServer<T, R, P>(pub Arc<RegisteredServices<T, R, P>>);

impl<T, R, P> Clone for ProductServer<T, R, P> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T: ToolService, R: ResourceService, P: PromptService> ServerHandler
    for ProductServer<T, R, P>
{
    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::ListResourcesResult, ErrorData> {
        let principal = principal(&context)?;
        let resources = self
            .0
            .catalog
            .resource_definitions
            .iter()
            .filter(|r| {
                self.0
                    .catalog
                    .resource_scopes(&r.resource.uri)
                    .is_some_and(|scopes| permitted_scopes(principal, &scopes))
            })
            .filter(|r| selection_unsupported(principal, r.permissions, false).is_none())
            .map(|r| r.resource.clone())
            .collect();
        Ok(rmcp::model::ListResourcesResult::with_all_items(resources)
            .with_ttl_ms(0)
            .with_cache_scope(CacheScope::Private))
    }

    async fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::ListResourceTemplatesResult, ErrorData> {
        let principal = principal(&context)?;
        let templates = self
            .0
            .catalog
            .templates
            .iter()
            .filter(|r| offered(principal, r.permissions, false))
            .map(|r| r.template.clone())
            .collect();
        Ok(rmcp::model::ListResourceTemplatesResult::with_all_items(
            templates,
        ))
    }

    async fn read_resource(
        &self,
        request: rmcp::model::ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::ReadResourceResponse, ErrorData> {
        let principal = principal(&context)?;
        let service =
            self.0.resources.as_ref().ok_or_else(
                ErrorData::method_not_found::<rmcp::model::ReadResourceRequestMethod>,
            )?;
        let scopes = self
            .0
            .catalog
            .resource_scopes(&request.uri)
            .ok_or_else(|| ErrorData::invalid_params("Unknown resource", None))?;
        require_scopes(principal, &scopes)?;
        let _request =
            self.0
                .catalog
                .requests
                .register(principal, &context.id, context.ct.clone())?;
        let read = service.read(principal, &request.uri, context.ct.clone());
        let contents = Box::pin(read).await.map_err(ErrorData::from)?;
        Ok(rmcp::model::ReadResourceResult::new(contents)
            .with_ttl_ms(0)
            .with_cache_scope(CacheScope::Private)
            .into())
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::ListPromptsResult, ErrorData> {
        let principal = principal(&context)?;
        let prompts = self
            .0
            .catalog
            .prompt_definitions
            .iter()
            .filter(|p| offered(principal, p.permissions, false))
            .map(|p| p.prompt.clone())
            .collect();
        Ok(rmcp::model::ListPromptsResult::with_all_items(prompts)
            .with_ttl_ms(0)
            .with_cache_scope(CacheScope::Private))
    }

    async fn get_prompt(
        &self,
        request: rmcp::model::GetPromptRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::GetPromptResponse, ErrorData> {
        let principal = principal(&context)?;
        let service = self
            .0
            .prompts
            .as_ref()
            .ok_or_else(ErrorData::method_not_found::<rmcp::model::GetPromptRequestMethod>)?;
        let definition = self
            .0
            .catalog
            .prompt_definitions
            .iter()
            .find(|p| p.prompt.name == request.name)
            .ok_or_else(|| ErrorData::invalid_params("Unknown prompt", None))?;
        require_scopes(principal, &scopes(definition.permissions))?;
        let arguments = request.arguments.unwrap_or_default();
        let declared = definition.prompt.arguments.as_deref().unwrap_or_default();
        if arguments
            .iter()
            .any(|(name, value)| !value.is_string() || !declared.iter().any(|a| a.name == *name))
            || declared
                .iter()
                .any(|a| a.required == Some(true) && !arguments.contains_key(&a.name))
        {
            return Err(ErrorData::invalid_params("Invalid prompt arguments", None));
        }
        let prompt = service.get(principal, &request.name, Value::Object(arguments));
        Ok(Box::pin(prompt).await.map_err(ErrorData::from)?.into())
    }

    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Borrowed(&[
            ProtocolVersion::V_2026_07_28,
            ProtocolVersion::V_2025_11_25,
            ProtocolVersion::V_2025_06_18,
        ])
    }

    fn get_info(&self) -> ServerConfig {
        let mut capabilities = ServerCapabilities::builder().enable_tools().build();
        if self.0.resources.is_some() {
            capabilities.resources = Some(Default::default());
        }
        if self.0.prompts.is_some() {
            capabilities.prompts = Some(Default::default());
        }
        let mut config = ServerConfig::new(capabilities)
            .with_server_info(self.0.catalog.server_info.clone())
            .with_protocol_version(ProtocolVersion::V_2026_07_28);
        config.instructions.clone_from(&self.0.catalog.instructions);
        config
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let principal = principal(&context)?;
        let tools = self
            .0
            .catalog
            .protocol_tools
            .iter()
            .zip(&self.0.catalog.definitions)
            .filter(|(_, tool)| offered(principal, tool.permissions, tool.selects))
            .map(|(tool, _)| tool.clone())
            .collect();
        Ok(ListToolsResult::with_all_items(tools)
            .with_ttl_ms(0)
            .with_cache_scope(CacheScope::Private))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.0
            .catalog
            .protocol_tools
            .iter()
            .find(|tool| tool.name == name)
            .cloned()
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let principal = principal(&context)?;
        let Some(definition) = self.0.catalog.tool(&request.name) else {
            tool_metrics::record_unknown();
            return Err(ErrorData::invalid_params("Unknown tool", None));
        };
        let span = tracing::info_span!("mcp tool", tool = definition.name.as_str());
        if !permitted(principal, definition.permissions) {
            span.in_scope(|| tool_metrics::record(definition, ToolOutcome::Denied, None));
            if let Some(denial) = grant_required(principal, &scopes(definition.permissions)) {
                return Ok(ToolError::from(denial).into_result().into());
            }
            return Err(ErrorData::invalid_request("insufficient_scope", None));
        }
        if let Some(denial) =
            selection_unsupported(principal, definition.permissions, definition.selects)
        {
            span.in_scope(|| tool_metrics::record(definition, ToolOutcome::Denied, None));
            return Ok(ToolError::from(denial).into_result().into());
        }
        let can_ask = definition.asks_first && principal.caller().is_some();
        if !can_ask && let Some(denial) = must_ask_first(principal, &scopes(definition.permissions))
        {
            span.in_scope(|| tool_metrics::record(definition, ToolOutcome::Denied, None));
            return Ok(ToolError::from(denial).into_result().into());
        }
        self.run_tool(principal, definition, request, &context)
            .instrument(span)
            .await
    }
}

impl<T: ToolService, R: ResourceService, P: PromptService> ProductServer<T, R, P> {
    async fn run_tool(
        &self,
        principal: &Principal,
        definition: &ScopedTool,
        request: CallToolRequestParams,
        context: &RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let started = SystemClock.instant();
        let _request =
            self.0
                .catalog
                .requests
                .register(principal, &context.id, context.ct.clone())?;
        let principal = principal.clone().with_needed(definition.permissions);
        let call = self.0.service.call(
            &principal,
            &request.name,
            Value::Object(request.arguments.unwrap_or_default()),
            context.ct.clone(),
        );
        let result = Box::pin(call).await;
        let outcome = if result.is_ok() {
            ToolOutcome::Success
        } else {
            ToolOutcome::Error
        };
        tool_metrics::record(definition, outcome, Some(started.elapsed()));
        let response = match result {
            Ok(value) => {
                let mut result = CallToolResult::structured(value);
                if let Some(prefix) = &self.0.catalog.success_text_prefix {
                    for content in &mut result.content {
                        if let rmcp::model::ContentBlock::Text(text) = content {
                            text.text.insert_str(0, prefix);
                        }
                    }
                }
                result
            }
            Err(error) => error.into_result(),
        };
        Ok(response.into())
    }
}

fn principal(context: &RequestContext<RoleServer>) -> Result<&Principal, ErrorData> {
    context
        .extensions
        .get::<http::request::Parts>()
        .and_then(|parts| parts.extensions.get::<Principal>())
        .ok_or_else(|| ErrorData::invalid_request("Authentication required", None))
}

pub(crate) fn permitted(principal: &Principal, permissions: &[Permission]) -> bool {
    permitted_scopes(principal, &scopes(permissions))
}

pub(crate) fn permitted_scopes(principal: &Principal, scopes: &[&str]) -> bool {
    scopes
        .iter()
        .all(|scope| principal.scopes().contains(*scope))
}

/// Whether a list shows the caller something it can use.
fn offered(principal: &Principal, permissions: &[Permission], selects: bool) -> bool {
    permitted(principal, permissions)
        && selection_unsupported(principal, permissions, selects).is_none()
}

fn require_scopes(principal: &Principal, scopes: &[&'static str]) -> Result<(), ErrorData> {
    if permitted_scopes(principal, scopes) {
        let needed: Vec<_> = scopes.iter().copied().map(Permission::new).collect();
        if let Some(denial) = selection_unsupported(principal, &needed, false) {
            return Err(ErrorData::invalid_request(
                SELECTION_UNSUPPORTED_CODE,
                Some(selection_unsupported_content(&denial)),
            ));
        }
        return must_ask_first(principal, scopes).map_or(Ok(()), |denial| {
            Err(ErrorData::invalid_request(
                MUST_ASK_FIRST_CODE,
                Some(must_ask_first_content(&denial)),
            ))
        });
    }
    if let Some(denial) = grant_required(principal, scopes) {
        return Err(ErrorData::invalid_request(
            GRANT_REQUIRED_CODE,
            Some(denial_content(&denial, "code")),
        ));
    }
    Err(ErrorData::invalid_request("insufficient_scope", None))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACCOUNT_READ: Permission = Permission::new("account:read");

    fn definition() -> ScopedTool {
        ScopedTool {
            name: "read_account".into(),
            description: "Read the account".into(),
            input_schema: json!({"type": "object", "additionalProperties": false}),
            output_schema: Some(json!({"type": "object", "required": ["id"]})),
            permissions: &[ACCOUNT_READ],
            asks_first: false,
            selects: false,
            annotations: Default::default(),
        }
    }

    #[tokio::test]
    async fn scope_filtering_requires_every_grant_from_the_effective_principal() {
        let issuer = baukit_test::MockOidcServer::start().await.expect("issuer");
        let config = baukit_auth::OidcConfig::new(issuer.issuer(), "https://mcp.example/mcp")
            .expect("config");
        let verifier = baukit_auth::OidcVerifier::discover(config)
            .await
            .expect("verifier");
        let claims = issuer
            .claims(
                "alice",
                "https://mcp.example/mcp",
                std::time::Duration::from_secs(300),
            )
            .expect("claims")
            .claim("scope", "items:read learning:read");
        let token = issuer.mint(&claims).expect("token");
        let principal = Principal::from(verifier.verify(&token).await.expect("principal"));
        assert!(permitted_scopes(
            &principal,
            &["items:read", "learning:read"]
        ));
        assert!(!permitted_scopes(
            &principal,
            &["items:read", "private:read"]
        ));
        let effective = principal.with_scopes(["items:read".into()]);
        assert!(permitted_scopes(&effective, &["items:read"]));
        assert!(!permitted_scopes(&effective, &["learning:read"]));
    }

    #[test]
    fn default_custom_and_text_only_tool_errors_preserve_their_content() {
        let default = ToolError::new("not_found", "Item not found").into_result();
        assert_eq!(default.is_error, Some(true));
        assert_eq!(
            default.structured_content,
            Some(json!({"code":"not_found","message":"Item not found"}))
        );
        let custom = ToolError::new("stale", "Reload revision 7")
            .with_structured_content(json!({"data":null,"error":{"currentRevision":7}}))
            .into_result();
        assert_eq!(custom.is_error, Some(true));
        assert_eq!(
            custom.structured_content,
            Some(json!({"data":null,"error":{"currentRevision":7}}))
        );
        assert_eq!(
            serde_json::to_value(custom.content).expect("content"),
            json!([{"type":"text","text":"Reload revision 7"}])
        );
        let text = ToolError::new("not_found", "Item not found")
            .text_only()
            .into_result();
        assert_eq!(text.is_error, Some(true));
        assert_eq!(text.structured_content, None);
        assert_eq!(
            serde_json::to_value(text.content).expect("content"),
            json!([{"type":"text","text":"Item not found"}])
        );
    }

    #[test]
    fn drift_contract_preserves_schemas_scopes_and_annotations() {
        let tool = definition();
        let contract = tool_schema(std::slice::from_ref(&tool)).expect("contract");
        assert_eq!(contract["tools"][0]["inputSchema"], tool.input_schema);
        assert_eq!(
            contract["tools"][0]["outputSchema"],
            tool.output_schema.expect("output")
        );
        assert_eq!(contract["scopes"]["read_account"], json!(["account:read"]));
        assert_eq!(contract["tools"][0]["annotations"]["readOnlyHint"], true);
        assert_eq!(
            contract["tools"][0]["annotations"]["destructiveHint"],
            false
        );
        assert_eq!(contract["tools"][0]["annotations"]["openWorldHint"], false);
    }

    fn with(permissions: &'static [Permission], annotations: ToolAnnotations) -> ScopedTool {
        ScopedTool {
            permissions,
            asks_first: false,
            selects: false,
            annotations,
            ..definition()
        }
    }

    #[test]
    fn hints_follow_the_actions_of_the_permissions() {
        const WRITE: Permission = Permission::new("notes:write");
        const DELETE: Permission = Permission::new("notes:delete");
        const SEND: Permission = Permission::new("invites:send");
        const SPEND: Permission = Permission::new("credits:spend");
        const FETCH: Permission = Permission::new("pages:fetch");
        let cases: [(&'static [Permission], [bool; 3]); 8] = [
            (&[ACCOUNT_READ], [true, false, false]),
            (&[WRITE], [false, false, false]),
            (&[DELETE], [false, true, false]),
            (&[SEND], [false, false, true]),
            (&[SPEND], [false, false, false]),
            (&[FETCH], [false, false, true]),
            (&[ACCOUNT_READ, FETCH], [false, false, true]),
            (&[FETCH, WRITE, DELETE], [false, true, true]),
        ];
        for (permissions, [read_only, destructive, open_world]) in cases {
            let tool = with(permissions, ToolAnnotations::default());
            let contract = tool_schema(&[tool]).expect("contract");
            assert_eq!(
                contract["tools"][0]["annotations"],
                json!({
                    "readOnlyHint": read_only,
                    "destructiveHint": destructive,
                    "openWorldHint": open_world
                }),
                "{permissions:?}"
            );
        }
    }

    #[test]
    fn a_tool_can_replace_each_hint_but_not_claim_to_only_read() {
        const WRITE: &[Permission] = &[Permission::new("account:write")];
        const FETCH: &[Permission] = &[ACCOUNT_READ, Permission::new("pages:fetch")];
        let overwrite = ToolAnnotations::with_title("Replace account")
            .destructive(true)
            .idempotent(true)
            .open_world(true);
        let contract = tool_schema(&[with(WRITE, overwrite)]).expect("contract");
        assert_eq!(
            contract["tools"][0]["annotations"],
            json!({
                "title": "Replace account", "readOnlyHint": false, "destructiveHint": true,
                "idempotentHint": true, "openWorldHint": true
            })
        );
        let cautious = with(&[ACCOUNT_READ], ToolAnnotations::new().read_only(false));
        let contract = tool_schema(&[cautious]).expect("contract");
        assert_eq!(
            contract["tools"][0]["annotations"],
            json!({"readOnlyHint": false, "destructiveHint": false, "openWorldHint": false})
        );
        for permissions in [WRITE, FETCH] {
            let claim = with(permissions, ToolAnnotations::new().read_only(true));
            let error = tool_schema(&[claim]).expect_err("false claim");
            assert!(error.to_string().contains("readOnlyHint"), "{error}");
        }
    }

    #[test]
    fn ambiguous_tools_invalid_schemas_and_wrong_permissions_are_rejected() {
        const REFUSED: [&[Permission]; 5] = [
            &[],
            &[Permission::new("")],
            &[Permission::new("account")],
            &[ACCOUNT_READ, Permission::new("account:nuke")],
            &[Permission::new("account:write").on_by_default()],
        ];
        let tool = definition();
        assert!(tool_schema(&[tool.clone(), tool.clone()]).is_err());
        for name in [String::new(), "x".repeat(MAX_TOOL_NAME_BYTES + 1)] {
            assert!(
                tool_schema(&[ScopedTool {
                    name,
                    ..tool.clone()
                }])
                .is_err()
            );
        }
        for permissions in REFUSED {
            assert!(tool_schema(&[with(permissions, ToolAnnotations::default())]).is_err());
        }
        assert!(
            tool_schema(&[ScopedTool {
                input_schema: json!([]),
                ..tool.clone()
            }])
            .is_err()
        );
        assert!(
            tool_schema(&[ScopedTool {
                output_schema: Some(json!(false)),
                ..tool
            }])
            .is_err()
        );
    }
}
