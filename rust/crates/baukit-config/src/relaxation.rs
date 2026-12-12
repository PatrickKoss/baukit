use std::collections::BTreeMap;

use config::{Value, ValueKind};

use crate::{Environment, STANDARD_KEYS, ValidationError};

const PREFIX: &str = "allow_";

/// Reports every `allow_` setting that is true outside local and has no registered reason.
pub(crate) fn unexplained(
    merged: &Value,
    environment: Environment,
    reasons: &BTreeMap<String, String>,
) -> Vec<ValidationError> {
    if environment == Environment::Local {
        return Vec::new();
    }
    let mut enabled = Vec::new();
    collect_enabled(merged, "", &mut enabled);
    enabled.sort();
    enabled
        .into_iter()
        .filter_map(|path| {
            let message = match reasons.get(&path.to_lowercase()) {
                Some(reason) if !reason.trim().is_empty() => return None,
                Some(_) => "`allow_outside_local` names it without a reason",
                None => {
                    "must not be true outside local, unless `allow_outside_local` gives a reason"
                }
            };
            Some(ValidationError::new(reported_path(&path), message))
        })
        .collect()
}

fn collect_enabled(value: &Value, path: &str, enabled: &mut Vec<String>) {
    let ValueKind::Table(table) = &value.kind else {
        return;
    };
    for (key, value) in table {
        let child = if path.is_empty() {
            key.clone()
        } else {
            format!("{path}.{key}")
        };
        if key.to_lowercase().starts_with(PREFIX) && value.clone().into_bool().unwrap_or(false) {
            enabled.push(child.clone());
        }
        collect_enabled(value, &child, enabled);
    }
}

/// Product settings are reported under `product`, like every other product validation error.
fn reported_path(path: &str) -> String {
    let section = path.split('.').next().unwrap_or(path);
    if STANDARD_KEYS.contains(&section) {
        path.to_owned()
    } else {
        format!("product.{path}")
    }
}
