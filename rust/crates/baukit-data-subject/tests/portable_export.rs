use std::path::PathBuf;

use baukit_data_subject::{
    EXPORT_FORMAT, EXPORT_FORMAT_VERSION, EXPORT_SCHEMA, PortableCategory, PortableExport,
    PortableExportError,
};
use jiff::Timestamp;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn validator() -> Result<jsonschema::Validator, Box<dyn std::error::Error>> {
    let schema: Value = serde_json::from_str(EXPORT_SCHEMA)?;
    Ok(jsonschema::draft202012::new(&schema)?)
}

fn category_validator() -> Result<jsonschema::Validator, Box<dyn std::error::Error>> {
    let schema: Value = serde_json::from_str(EXPORT_SCHEMA)?;
    let category = json!({
        "$schema": schema.get("$schema"),
        "$defs": schema.get("$defs"),
        "$ref": "#/$defs/category",
    });
    Ok(jsonschema::draft202012::new(&category)?)
}

fn sample() -> Result<PortableExport, Box<dyn std::error::Error>> {
    let at: Timestamp = "2026-12-03T10:00:00Z".parse()?;
    Ok(PortableExport::new(
        at,
        vec![
            PortableCategory::new("profile", vec![json!({"id": "u-1"})])?,
            PortableCategory::new("items", vec![json!({"name": "a"}), json!({"name": "b"})])?,
            PortableCategory::new("consents", vec![])?,
        ],
    )?)
}

#[test]
fn a_built_document_validates_against_the_schema() -> TestResult {
    let document = serde_json::to_value(sample()?)?;
    validator()?
        .validate(&document)
        .map_err(|e| e.to_string())?;
    assert_eq!(document["format"], EXPORT_FORMAT);
    assert_eq!(document["formatVersion"], EXPORT_FORMAT_VERSION);
    assert_eq!(document["exportedAt"], "2026-12-03T10:00:00Z");
    assert_eq!(document["categories"][1]["records"][1]["name"], "b");
    Ok(())
}

#[test]
fn the_schema_rejects_a_missing_or_unknown_version() -> TestResult {
    let validator = validator()?;
    let mut document = serde_json::to_value(sample()?)?;
    document["formatVersion"] = json!("2");
    assert!(!validator.is_valid(&document));
    if let Some(object) = document.as_object_mut() {
        object.remove("formatVersion");
    }
    assert!(!validator.is_valid(&document));
    Ok(())
}

#[test]
fn the_schema_rejects_non_object_records_and_bad_names() -> TestResult {
    let validator = validator()?;
    let mut document = serde_json::to_value(sample()?)?;
    document["categories"][0]["records"] = json!([1]);
    assert!(!validator.is_valid(&document));
    let mut document = serde_json::to_value(sample()?)?;
    document["categories"][0]["category"] = json!("Profile");
    assert!(!validator.is_valid(&document));
    Ok(())
}

#[test]
fn asynchronous_export_parts_match_the_category_definition() -> TestResult {
    let validator = category_validator()?;
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../fixtures/data-subject/v1");
    for part in ["export-part-1.json", "export-part-2.json"] {
        let value: Value = serde_json::from_slice(&std::fs::read(root.join(part))?)?;
        validator.validate(&value).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[test]
fn constructors_refuse_what_the_schema_refuses() {
    assert!(matches!(
        PortableCategory::new("Items", vec![]),
        Err(PortableExportError::InvalidCategory)
    ));
    assert!(matches!(
        PortableCategory::new("", vec![]),
        Err(PortableExportError::InvalidCategory)
    ));
    assert!(matches!(
        PortableCategory::new(&"a".repeat(129), vec![]),
        Err(PortableExportError::InvalidCategory)
    ));
    assert!(PortableCategory::new(&"a".repeat(128), vec![]).is_ok());
    assert!(matches!(
        PortableCategory::new("items", vec![json!("text")]),
        Err(PortableExportError::RecordNotObject)
    ));
    let duplicate = PortableCategory::new("items", vec![]).map(|c| vec![c.clone(), c]);
    assert!(matches!(
        duplicate.and_then(|c| PortableExport::new(Timestamp::UNIX_EPOCH, c)),
        Err(PortableExportError::DuplicateCategory)
    ));
}

#[test]
fn parse_round_trips_and_rejects_other_versions() -> TestResult {
    let document = sample()?;
    let bytes = serde_json::to_vec(&document)?;
    assert_eq!(PortableExport::parse(&bytes)?, document);
    let mut value: Value = serde_json::from_slice(&bytes)?;
    value["formatVersion"] = json!("2");
    assert!(matches!(
        PortableExport::parse(&serde_json::to_vec(&value)?),
        Err(PortableExportError::UnsupportedFormat)
    ));
    value["formatVersion"] = json!("1");
    value["categories"][0]["category"] = json!("items");
    assert!(matches!(
        PortableExport::parse(&serde_json::to_vec(&value)?),
        Err(PortableExportError::DuplicateCategory)
    ));
    assert!(matches!(
        PortableExport::parse(b"{}"),
        Err(PortableExportError::Malformed(_))
    ));
    Ok(())
}

#[test]
fn debug_output_omits_record_content() -> TestResult {
    let category = PortableCategory::new("items", vec![json!({"secret": "hunter2"})])?;
    assert!(!format!("{category:?}").contains("hunter2"));
    Ok(())
}
