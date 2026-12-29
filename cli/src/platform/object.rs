//! Reads the fields of a rendered object.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::policy::{kind_of, name_of, namespace_of};

pub type Labels = BTreeMap<String, String>;

/// The text at `pointer`, or `None` when it is missing or empty.
pub fn text<'a>(object: &'a Value, pointer: &str) -> Option<&'a str> {
    object
        .pointer(pointer)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

pub fn items<'a>(object: &'a Value, pointer: &str) -> &'a [Value] {
    object
        .pointer(pointer)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

pub fn texts<'a>(object: &'a Value, pointer: &str) -> impl Iterator<Item = &'a str> {
    items(object, pointer).iter().filter_map(Value::as_str)
}

pub fn port_at(object: &Value, pointer: &str) -> Option<u16> {
    object
        .pointer(pointer)
        .and_then(Value::as_u64)
        .and_then(|port| u16::try_from(port).ok())
}

pub fn labels(object: &Value, pointer: &str) -> Labels {
    object
        .pointer(pointer)
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
        .collect()
}

/// The API group, empty for the core group.
pub fn group_of(object: &Value) -> &str {
    text(object, "/apiVersion")
        .and_then(|version| version.split_once('/'))
        .map_or("", |(group, _)| group)
}

/// `<Kind>/<namespace>/<name>`, or `<Kind>/<name>` for a cluster-scoped object.
pub fn reference(object: &Value) -> String {
    let (kind, name) = (kind_of(object), name_of(object));
    match namespace_of(object) {
        Some(namespace) => format!("{kind}/{namespace}/{name}"),
        None => format!("{kind}/{name}"),
    }
}

/// Whether a Kubernetes label selector matches. An empty selector matches everything.
pub fn selects(selector: &Value, labels: &Labels) -> bool {
    let expression = |expression: &Value| {
        let found = text(expression, "/key").and_then(|key| labels.get(key));
        let listed =
            found.is_some_and(|found| texts(expression, "/values").any(|value| value == found));
        match text(expression, "/operator") {
            Some("In") => listed,
            Some("NotIn") => !listed,
            Some("Exists") => found.is_some(),
            Some("DoesNotExist") => found.is_none(),
            _ => false,
        }
    };
    self::labels(selector, "/matchLabels")
        .iter()
        .all(|(key, value)| labels.get(key) == Some(value))
        && items(selector, "/matchExpressions").iter().all(expression)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_selector_reads_labels_and_expressions() {
        let pod = labels(&json!({"app": "orders", "tier": "api"}), "");
        for (selector, matches) in [
            (json!({}), true),
            (json!({"matchLabels": {"app": "orders"}}), true),
            (json!({"matchLabels": {"app": "billing"}}), false),
            (
                json!({"matchExpressions": [{"key": "tier", "operator": "In", "values": ["api"]}]}),
                true,
            ),
            (
                json!({"matchExpressions": [{"key": "tier", "operator": "NotIn", "values": ["api"]}]}),
                false,
            ),
            (
                json!({"matchExpressions": [{"key": "zone", "operator": "NotIn", "values": ["a"]}]}),
                true,
            ),
            (
                json!({"matchExpressions": [{"key": "tier", "operator": "Exists"}]}),
                true,
            ),
            (
                json!({"matchExpressions": [{"key": "tier", "operator": "DoesNotExist"}]}),
                false,
            ),
        ] {
            assert_eq!(selects(&selector, &pod), matches, "{selector}");
        }
    }
}
