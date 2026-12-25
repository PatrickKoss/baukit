use baukit_auth::access::{AccessTableError, permissions_schema};
use serde_json::Value;

use {{ context.app_crate }}_api::access::access_table;

/// The permissions of the API{% if context.mcp %} and the MCP tools{% endif %}, as `backend/permissions.json` pins them.
///
/// # Errors
///
/// Returns [`AccessTableError`] when the access rules cannot hold.
pub fn permission_list() -> Result<Value, AccessTableError> {
    let table = access_table()?;
{% if context.mcp %}    let tools = {{ context.app_crate }}_mcp::tool_definitions();
    let tools = tools
        .iter()
        .flat_map(|tool| tool.permissions.iter().copied());
    Ok(permissions_schema(table.permissions().chain(tools)))
{% else %}    Ok(permissions_schema(table.permissions()))
{% endif %}}
