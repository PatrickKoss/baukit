#![cfg(test)]
use baukit_mcp::{McpConfig, Permission, ScopedTool, tool_schema};
use serde_json::json;

const ITEMS_READ: Permission = Permission::new("items:read");
const CHOSEN_ITEMS_READ: Permission = ITEMS_READ.within("item");

#[test]
fn scope_configuration_matches_the_registry() {
    assert!(serde_json::from_value::<McpConfig>(json!({"scopes_supported": []})).is_err());
    let mut tool = ScopedTool {
        name: "read".into(),
        description: "Read product data".into(),
        input_schema: json!({"type": "object"}),
        output_schema: None,
        permissions: &[],
        asks_first: false,
        selects: false,
        annotations: Default::default(),
    };
    assert!(tool_schema(&[tool.clone()]).is_err());
    tool.permissions = &[ITEMS_READ];
    assert!(tool_schema(&[tool.clone()]).is_ok());
    tool.selects = true;
    assert!(tool_schema(&[tool.clone()]).is_err());
    tool.permissions = &[CHOSEN_ITEMS_READ];
    assert!(tool_schema(&[tool]).is_ok());
    let metadata = McpConfig::default().metadata(vec!["items:read".into()]);
    assert_eq!(metadata.scopes_supported, ["items:read"]);
}
