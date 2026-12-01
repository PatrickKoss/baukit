//! Validates the committed OSCAL component definition against the official NIST schema.
//!
//! The schema is not vendored: the test downloads the OSCAL v1.1.3 release asset and refuses it
//! unless its SHA-256 matches the pin below.

use std::{fs, path::Path, process::Command};

use anyhow::{Context, Result, ensure};
use serde_json::Value;
use sha2::{Digest, Sha256};

const SCHEMA_URL: &str =
    "https://github.com/usnistgov/OSCAL/releases/download/v1.1.3/oscal_component_schema.json";
const SCHEMA_SHA256: &str = "9bde069f8f65ec82ea626348cc40ae5d42b0f74c1a2a8b9289a1604bf521a15c";
const COMMITTED: &str = "compliance/oscal/component-definition.json";

fn schema() -> Result<Value> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("schema.json");
    let status = Command::new("curl")
        .args([
            "--silent",
            "--show-error",
            "--fail",
            "--location",
            "--output",
        ])
        .arg(&path)
        .arg(SCHEMA_URL)
        .status()?;
    ensure!(status.success(), "could not download {SCHEMA_URL}");
    let bytes = fs::read(&path)?;
    let digest: String = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    ensure!(
        digest == SCHEMA_SHA256,
        "schema sha256 {digest} does not match the pin"
    );
    Ok(serde_json::from_slice(&bytes)?)
}

fn committed() -> Result<Value> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .context("cli has no parent")?;
    Ok(serde_json::from_str(&fs::read_to_string(
        root.join(COMMITTED),
    )?)?)
}

#[test]
fn the_component_definition_matches_the_nist_schema() -> Result<()> {
    let validator = jsonschema::draft7::new(&schema()?)?;
    let document = committed()?;
    let errors: Vec<String> = validator
        .iter_errors(&document)
        .map(|error| format!("{} at {}", error, error.instance_path()))
        .collect();
    ensure!(errors.is_empty(), "{}", errors.join("\n"));

    let mut broken = document;
    let component = broken
        .pointer_mut("/component-definition/components/0")
        .and_then(Value::as_object_mut)
        .context("no component")?;
    component.insert("uuid".to_owned(), Value::from("not-a-uuid"));
    component.remove("type");
    ensure!(
        !validator.is_valid(&broken),
        "the schema accepted a broken component"
    );
    Ok(())
}
