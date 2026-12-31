use serde::Deserialize;
use serde_json::Value;

use crate::platform::{
    edges::{cluster::Cluster, workloads::Workload},
    object::{items, text, texts},
};

/// Parts of the name of a `ConfigMap` that holds links for people, or addresses of others.
const NOT_CONFIGURATION: [&str; 4] = ["dashboard", "policies", "realm", "rules"];

/// One named value in the configuration of a workload.
pub struct Setting {
    /// The variable, or the path of a key in a config file.
    pub name: String,
    pub value: String,
    /// The `ConfigMap` that holds it, when the workload mounts or imports one.
    pub config_map: Option<String>,
}

/// The variables, arguments and mounted config files of a workload. What a Secret holds is not
/// among them.
pub fn settings_of(cluster: &Cluster<'_>, workload: &Workload) -> Vec<Setting> {
    let mut found = Vec::new();
    for containers in ["/containers", "/initContainers"] {
        for container in items(&workload.pod, containers) {
            add_variables(cluster, workload, container, &mut found);
            for pointer in ["/command", "/args"] {
                for argument in texts(container, pointer) {
                    let name = argument.split(['=', ' ', '\n']).next().unwrap_or_default();
                    let is_option = name.starts_with('-') && name.len() < argument.len();
                    let name = if is_option { name } else { "args" };
                    found.push(Setting {
                        name: name.to_owned(),
                        value: argument.to_owned(),
                        config_map: None,
                    });
                }
            }
        }
    }
    let volumes = items(&workload.pod, "/volumes").iter();
    for volume in volumes
        .flat_map(|volume| std::iter::once(volume).chain(items(volume, "/projected/sources")))
    {
        let name = text(volume, "/configMap/name").unwrap_or_default();
        if NOT_CONFIGURATION.iter().any(|part| name.contains(part)) {
            continue;
        }
        for (file, content) in data(cluster, workload, name) {
            for (key, value) in lines_of(file, content) {
                found.push(Setting {
                    name: key,
                    value,
                    config_map: Some(name.to_owned()),
                });
            }
        }
    }
    found
}

fn add_variables(
    cluster: &Cluster<'_>,
    workload: &Workload,
    container: &Value,
    found: &mut Vec<Setting>,
) {
    let mut add = |name: &str, value: &str, config_map: Option<&str>| {
        for (name, value) in values_of(name, value) {
            found.push(Setting {
                name,
                value,
                config_map: config_map.map(str::to_owned),
            });
        }
    };
    for variable in items(container, "/env") {
        let name = text(variable, "/name").unwrap_or_default();
        if let Some(value) = text(variable, "/value") {
            add(name, value, None);
        }
        let map = text(variable, "/valueFrom/configMapKeyRef/name").unwrap_or_default();
        let key = text(variable, "/valueFrom/configMapKeyRef/key").unwrap_or_default();
        let value = data(cluster, workload, map).find(|(found, _)| *found == key);
        if let Some((_, value)) = value {
            add(name, value, Some(map));
        }
    }
    for source in items(container, "/envFrom") {
        let map = text(source, "/configMapRef/name").unwrap_or_default();
        let prefix = text(source, "/prefix").unwrap_or_default();
        for (key, value) in data(cluster, workload, map) {
            add(&format!("{prefix}{key}"), value, Some(map));
        }
    }
}

fn data<'a>(
    cluster: &Cluster<'a>,
    workload: &Workload,
    name: &str,
) -> impl Iterator<Item = (&'a str, &'a str)> {
    cluster
        .config_map(&workload.namespace, name)
        .and_then(|map| map.pointer("/data")?.as_object())
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| Some((key.as_str(), value.as_str()?)))
}

/// A variable that holds JSON is one setting for every value in it.
fn values_of(name: &str, value: &str) -> Vec<(String, String)> {
    let is_json = value.trim_start().starts_with(['[', '{']);
    match serde_json::from_str(value) {
        Ok(parsed) if is_json => {
            let mut found = Vec::new();
            walk(name, &parsed, &mut found);
            found
        }
        _ => vec![(name.to_owned(), value.to_owned())],
    }
}

/// The keys and values of a config file. Text that is neither JSON, YAML nor TOML counts line by
/// line, without its comments.
fn lines_of(file: &str, content: &str) -> Vec<(String, String)> {
    let is_table = |value: &Value| value.is_object() || value.is_array();
    let parsed = match content.parse::<toml::Table>() {
        Ok(table) if !table.is_empty() => serde_json::to_value(table).ok().map(|table| vec![table]),
        _ => serde_yaml_ng::Deserializer::from_str(content)
            .map(Value::deserialize)
            .collect::<Result<Vec<_>, _>>()
            .ok()
            .filter(|found| !found.is_empty() && found.iter().all(is_table)),
    };
    let mut found = Vec::new();
    if let Some(documents) = parsed {
        for document in documents.iter().filter(|document| !is_realm(document)) {
            walk("", document, &mut found);
        }
        return found;
    }
    for line in content.lines().map(str::trim) {
        if line.starts_with(['#', ';']) || line.starts_with("//") {
            continue;
        }
        let name = line
            .split([' ', '=', ':', '"', '\''])
            .find(|part| !part.is_empty())
            .unwrap_or(file);
        found.push((name.to_owned(), line.to_owned()));
    }
    found
}

/// A Keycloak realm lists the addresses of its clients, and Keycloak calls none of them.
fn is_realm(document: &Value) -> bool {
    text(document, "/realm").is_some() && document.pointer("/clients").is_some()
}

fn walk(name: &str, value: &Value, found: &mut Vec<(String, String)>) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                let name = if name.is_empty() {
                    key.clone()
                } else {
                    format!("{name}.{key}")
                };
                walk(&name, value, found);
            }
        }
        Value::Array(entries) => {
            for entry in entries {
                walk(name, entry, found);
            }
        }
        Value::String(text) => found.push((name.to_owned(), text.clone())),
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(found: &[(String, String)]) -> Vec<(&str, &str)> {
        found
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect()
    }

    #[test]
    fn every_format_of_a_config_file_gives_names_and_values() {
        for content in [
            "hub:\n  url: http://hub # not http://other\n",
            "[hub]\nurl = \"http://hub\"\n",
            "{\"hub\": {\"url\": \"http://hub\"}}",
        ] {
            assert_eq!(
                named(&lines_of("config", content)),
                [("hub.url", "http://hub")],
                "{content}"
            );
        }
        assert_eq!(
            named(&lines_of(
                "agent",
                "// http://other\nurl \"http://hub\" {\n}"
            )),
            [("url", "url \"http://hub\" {"), ("}", "}")]
        );
    }

    #[test]
    fn a_variable_with_json_keeps_the_inner_names() {
        let value = r#"[{"issuer": "https://id", "jwks_url": "http://keys"}]"#;
        assert_eq!(
            named(&values_of("ISSUERS", value)),
            [
                ("ISSUERS.issuer", "https://id"),
                ("ISSUERS.jwks_url", "http://keys")
            ]
        );
    }

    #[test]
    fn a_realm_file_holds_no_calls() {
        let realm = r#"{"realm": "example", "clients": [{"baseUrl": "https://orders.example"}]}"#;
        assert!(lines_of("realm.json", realm).is_empty());
    }
}
