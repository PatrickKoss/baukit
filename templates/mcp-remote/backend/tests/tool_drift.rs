use std::sync::Arc;

use baukit_mcp::{McpConfigError, service_schema};
use serde_json::Value;

use {{ context.app_crate }}_mcp::{NoItems, services};

fn served_schema() -> Result<Value, McpConfigError> {
    service_schema(&services(Arc::new(NoItems)))
}

fn committed_schema() -> serde_json::Result<Value> {
    serde_json::from_str(include_str!("../mcp-tools.json"))
}

#[test]
fn registered_tools_match_committed_schema() {
    assert_eq!(
        served_schema().expect("served schema")["tools"],
        committed_schema().expect("committed schema")["tools"],
        "update mcp-tools.json after reviewing tool schema, label and scope changes"
    );
}

#[test]
fn registered_resources_and_prompts_match_committed_schema() {
    let actual = served_schema().expect("served schema");
    let expected = committed_schema().expect("committed schema");
    assert_eq!(
        actual["resources"], expected["resources"],
        "update mcp-tools.json after reviewing resource definitions and scopes"
    );
    assert_eq!(
        actual["prompts"], expected["prompts"],
        "update mcp-tools.json after reviewing prompt arguments and scopes"
    );
}
