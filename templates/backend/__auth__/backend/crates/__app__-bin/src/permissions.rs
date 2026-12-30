use baukit_auth::access::{AccessTableError, Permission, permissions_schema};
use serde_json::Value;

use {{ context.app_crate }}_api::access::access_table;

/// Every permission of the API{% if context.mcp %} and the MCP tools{% endif %}. A permission may appear more than once.
///
/// # Errors
///
/// Returns [`AccessTableError`] when the access rules cannot hold.
pub fn permissions() -> Result<Vec<Permission>, AccessTableError> {
    let table = access_table()?;
{% if context.mcp %}    let tools = {{ context.app_crate }}_mcp::tool_definitions();
    let tools = tools
        .iter()
        .flat_map(|tool| tool.permissions.iter().copied());
    Ok(table.permissions().chain(tools).collect())
{% else %}    Ok(table.permissions().collect())
{% endif %}}

/// The permissions as `backend/permissions.json` pins them.
///
/// # Errors
///
/// Returns [`AccessTableError`] when the access rules cannot hold.
pub fn permission_list() -> Result<Value, AccessTableError> {
    Ok(permissions_schema(permissions()?))
}
