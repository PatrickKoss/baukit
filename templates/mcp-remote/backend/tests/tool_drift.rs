use baukit_mcp::tool_schema;
use serde_json::Value;

use {{ context.app_crate }}_mcp::{tool_definitions, tools_schema};

fn committed_schema() -> serde_json::Result<Value> {
    serde_json::from_str(include_str!("../mcp-tools.json"))
}

#[test]
fn registered_tools_match_committed_schema() {
    let actual = tool_schema(&tool_definitions()).expect("tool schema");
    assert_eq!(
        actual,
        committed_schema().expect("committed schema")["tools"],
        "update mcp-tools.json after reviewing tool schema and scope changes"
    );
}

#[test]
fn registered_resources_and_prompts_match_committed_schema() {
    let actual = tools_schema().expect("capability schema");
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
