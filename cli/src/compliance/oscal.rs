//! Renders the catalog as an OSCAL 1.1.3 component definition.

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::catalog::{CATALOG_PATH, Catalog, Control};

/// Where the rendered component definition is committed, next to the catalog.
pub const OSCAL_PATH: &str = "compliance/oscal/component-definition.json";
pub const OSCAL_VERSION: &str = "1.1.3";
const NAMESPACE: &str = "urn:baukit:oscal";
const COMPONENT_TITLE: &str = "baukit";
const UUID_VERSION_NAME_BASED: u8 = 0x50;
const UUID_VARIANT_RFC4122: u8 = 0x80;
const UUID_DASHES_BEFORE: [usize; 4] = [4, 6, 8, 10];

/// The OSCAL JSON text for `catalog`, pretty-printed with a trailing newline.
///
/// # Errors
///
/// Returns an error if the document cannot be serialized.
pub fn render(catalog: &Catalog) -> serde_json::Result<String> {
    let mut text = serde_json::to_string_pretty(&document(catalog))?;
    text.push('\n');
    Ok(text)
}

fn document(catalog: &Catalog) -> Value {
    let mut implementations = vec![baukit_implementation(catalog)];
    implementations.extend(framework_implementations(catalog));
    json!({
        "component-definition": {
            "uuid": uuid("component-definition"),
            "metadata": {
                "title": catalog.catalog.title,
                "last-modified": catalog.catalog.last_modified,
                "version": catalog.catalog.revision,
                "oscal-version": OSCAL_VERSION,
            },
            "components": [{
                "uuid": uuid("component"),
                "type": "software",
                "title": COMPONENT_TITLE,
                "description": catalog.catalog.description,
                "control-implementations": implementations,
            }],
        }
    })
}

fn baukit_implementation(catalog: &Catalog) -> Value {
    let requirements: Vec<Value> = catalog
        .controls
        .iter()
        .map(|control| {
            let mut props = vec![prop("title", &control.title)];
            props.extend(
                control
                    .enforced_by
                    .iter()
                    .map(|enforcement| prop("enforced-by", &enforcement.describe())),
            );
            json!({
                "uuid": uuid(&format!("control:{}", control.id)),
                "control-id": control.id.to_lowercase(),
                "description": control.statement.trim(),
                "props": props,
            })
        })
        .collect();
    json!({
        "uuid": uuid("implementation:baukit"),
        "source": CATALOG_PATH,
        "description": "Baukit engineering controls and what in the repository enforces each one.",
        "implemented-requirements": requirements,
    })
}

fn framework_implementations(catalog: &Catalog) -> Vec<Value> {
    catalog
        .clauses()
        .into_iter()
        .filter_map(|(key, clauses)| {
            let framework = catalog.frameworks.get(key)?;
            let requirements: Vec<Value> = clauses
                .into_iter()
                .map(|(clause, controls)| clause_requirement(key, clause, &controls))
                .collect();
            Some(json!({
                "uuid": uuid(&format!("implementation:{key}")),
                "source": framework.source,
                "description": format!("Baukit controls mapped to {}.", framework.title),
                "props": [prop("framework", key)],
                "implemented-requirements": requirements,
            }))
        })
        .collect()
}

fn clause_requirement(key: &str, clause: &str, controls: &[&Control]) -> Value {
    let implemented_by: Vec<String> = controls
        .iter()
        .map(|control| format!("{} {}", control.id, control.title))
        .collect();
    let mut props = vec![prop("clause", clause)];
    props.extend(
        controls
            .iter()
            .map(|control| prop("baukit-control", &control.id)),
    );
    json!({
        "uuid": uuid(&format!("clause:{key}:{clause}")),
        "control-id": control_token(key, clause),
        "description": format!("{clause} is implemented by {}.", implemented_by.join("; ")),
        "props": props,
    })
}

fn prop(name: &str, value: &str) -> Value {
    json!({ "name": name, "ns": NAMESPACE, "value": value })
}

/// An OSCAL token for a clause: the framework key, then the clause in lowercase with every run
/// of characters other than letters, digits and dots replaced by one dash.
#[must_use]
pub fn control_token(key: &str, clause: &str) -> String {
    let mut token = format!("{key}_");
    let mut pending_dash = false;
    for character in clause.chars().flat_map(char::to_lowercase) {
        if character.is_ascii_alphanumeric() || character == '.' {
            if pending_dash && !token.ends_with('_') {
                token.push('-');
            }
            pending_dash = false;
            token.push(character);
        } else {
            pending_dash = true;
        }
    }
    token
}

/// A stable name-based UUID, so the rendered file only changes when the catalog does. The OSCAL
/// schema accepts versions 4 and 5 only, so the SHA-256 prefix carries the version 5 bits.
#[must_use]
pub fn uuid(name: &str) -> String {
    let digest = Sha256::digest(format!("baukit-oscal:{name}").as_bytes());
    let mut bytes = [0_u8; 16];
    for (target, source) in bytes.iter_mut().zip(digest.iter()) {
        *target = *source;
    }
    if let Some(byte) = bytes.get_mut(6) {
        *byte = (*byte & 0x0f) | UUID_VERSION_NAME_BASED;
    }
    if let Some(byte) = bytes.get_mut(8) {
        *byte = (*byte & 0x3f) | UUID_VARIANT_RFC4122;
    }
    let mut text = String::with_capacity(36);
    for (index, byte) in bytes.iter().enumerate() {
        if UUID_DASHES_BEFORE.contains(&index) {
            text.push('-');
        }
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_keep_letters_digits_and_dots() {
        assert_eq!(control_token("gdpr", "Art. 32(1)(b)"), "gdpr_art.-32-1-b");
        assert_eq!(control_token("iso27001", "A.8.8"), "iso27001_a.8.8");
        assert_eq!(control_token("bsig", "§ 30 (2) Nr. 4"), "bsig_30-2-nr.-4");
    }

    #[test]
    fn uuids_are_stable_version_five() {
        let first = uuid("component");
        assert_eq!(first, uuid("component"));
        assert_ne!(first, uuid("component-definition"));
        let groups: Vec<&str> = first.split('-').collect();
        assert_eq!(
            groups.iter().map(|group| group.len()).collect::<Vec<_>>(),
            [8, 4, 4, 4, 12]
        );
        assert!(groups[2].starts_with('5'), "{first}");
        assert!(
            matches!(groups[3].chars().next(), Some('8' | '9' | 'a' | 'b')),
            "{first}"
        );
    }
}
