//! OAuth-protected MCP over stateless Streamable HTTP.

mod cancellation;
mod capabilities;
mod client_grant;
mod config;
mod introspection;
mod policy;
mod security;
mod server;
#[cfg(feature = "suite")]
mod suite;
mod tool_labels;
mod tool_metrics;
#[cfg(feature = "suite")]
pub use suite::{SuiteLinksTool, SuiteOwnerResolver, WithSuiteLinks, suite_links_definition};

pub use baukit_auth::access::{Action, Permission};
pub use capabilities::{
    CapabilityError, McpServices, NoPrompts, NoResources, Prompt, PromptArgument, PromptMessage,
    PromptResult, PromptService, Resource, ResourceContents, ResourceService, ResourceTemplate,
    Role, ScopedPrompt, ScopedResource, ScopedResourceTemplate, capability_schema, prompt_schema,
    resource_schema, service_schema,
};
pub use client_grant::ClientGrantPolicy;
pub use rmcp::model::{Implementation, ToolAnnotations};
pub use tokio_util::sync::CancellationToken;

pub use config::{McpConfig, McpConfigError, ProtectedResourceMetadata};
pub use introspection::{KeycloakIntrospectionConfig, KeycloakIntrospectionPolicy};
pub use policy::{
    AuthenticationPolicy, JwtOnlyPolicy, PolicyDenial, Principal, SelectedPolicy, VerifiedPrincipal,
};
pub use security::router;
pub use server::{ScopedTool, ToolError, ToolService, tool_schema};
pub use tool_labels::{
    MAX_FIELD_LABEL_CHARS, MAX_TOOL_TITLE_CHARS, TOOL_LABELS_META_KEY, ToolLabel, ToolLabelError,
    ToolLabels,
};
pub use tool_metrics::{MCP_TOOL_CALLS_TOTAL, MCP_TOOL_DURATION_SECONDS};

/// MCP request headers to add to a product's CORS policy.
pub const ALLOWED_HEADERS: [&str; 3] = ["mcp-protocol-version", "mcp-method", "mcp-name"];

// Compiles the README's examples so they cannot drift from the API.
#[doc = include_str!("../README.md")]
#[cfg(doctest)]
struct ReadmeDoctests;
