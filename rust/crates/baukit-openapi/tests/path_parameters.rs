#![cfg(test)]
use std::error::Error;

use baukit_openapi::{check_no_drift, write_schema};
use serde_json::{Value, json};
use tempfile::tempdir;
use utoipa::openapi::OpenApi;

/// What the drift check says about a document whose committed file is current.
fn failure(document: &OpenApi) -> Result<Option<String>, Box<dyn Error>> {
    let directory = tempdir()?;
    let path = directory.path().join("openapi.json");
    write_schema(document, &path)?;
    let Err(error) = check_no_drift(document, &path) else {
        return Ok(None);
    };
    assert!(!error.is_drift());
    Ok(Some(error.to_string()))
}

fn parsed(paths: &Value) -> Result<OpenApi, serde_json::Error> {
    serde_json::from_value(json!({
        "openapi": "3.1.0",
        "info": {"title": "Notes", "version": "1"},
        "paths": paths,
    }))
}

#[test]
fn a_query_struct_documented_in_the_path_fails_and_names_the_fix() -> Result<(), Box<dyn Error>> {
    let limit = json!({"in": "path", "name": "limit", "required": true});
    let paths = json!({"/notes": {"get": {"parameters": [limit], "responses": {}}}});
    let message = failure(&parsed(&paths)?)?.ok_or("the check passed")?;
    assert!(message.contains("\"limit\" of GET /notes"), "{message}");
    assert!(message.contains("parameter_in = Query"), "{message}");
    Ok(())
}

#[test]
fn path_parameters_of_the_path_and_query_parameters_pass() -> Result<(), Box<dyn Error>> {
    let id = json!({"in": "path", "name": "id", "required": true});
    let limit = json!({"in": "query", "name": "limit", "required": true});
    let paths = json!({"/notes/{id}": {"get": {"parameters": [id, limit], "responses": {}}}});
    assert_eq!(failure(&parsed(&paths)?)?, None);

    let wildcard = json!({"in": "path", "name": "key", "required": true});
    let paths = json!({"/files/{*key}": {"get": {"parameters": [wildcard], "responses": {}}}});
    assert_eq!(failure(&parsed(&paths)?)?, None);
    Ok(())
}

#[test]
fn a_parameter_shared_by_the_methods_of_a_path_counts_too() -> Result<(), Box<dyn Error>> {
    let shared = json!({"in": "path", "name": "noteId", "required": true});
    let paths = json!({"/notes/{id}": {"parameters": [shared], "get": {"responses": {}}}});
    let message = failure(&parsed(&paths)?)?.ok_or("the check passed")?;
    assert!(message.contains("\"noteId\" of /notes/{id}"), "{message}");
    Ok(())
}
