//! The check that every documented path parameter is in the path.

use std::fmt;

use serde_json::{Map, Value};

#[derive(Debug)]
pub(crate) struct UnknownPathParameter {
    path: String,
    /// The method, or nothing for a parameter that every method of the path shares.
    method: Option<String>,
    name: String,
}

impl fmt::Display for UnknownPathParameter {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:?} of ", self.name)?;
        if let Some(method) = &self.method {
            write!(formatter, "{} ", method.to_uppercase())?;
        }
        formatter.write_str(&self.path)
    }
}

pub(crate) fn find_unknown_path_parameters(document: &Value) -> Vec<UnknownPathParameter> {
    let paths = document.get("paths").and_then(Value::as_object);
    paths
        .into_iter()
        .flatten()
        .flat_map(|(path, item)| {
            let shared = path_parameters(item).map(|name| (None, name));
            let operations = item.as_object().into_iter().flat_map(operations);
            shared
                .chain(operations)
                .filter(|(_, name)| !has_placeholder(path, name))
                .map(|(method, name)| UnknownPathParameter {
                    path: path.clone(),
                    method: method.map(str::to_owned),
                    name: name.to_owned(),
                })
        })
        .collect()
}

fn operations(item: &Map<String, Value>) -> impl Iterator<Item = (Option<&str>, &str)> {
    item.iter().flat_map(|(method, operation)| {
        path_parameters(operation).map(|name| (Some(method.as_str()), name))
    })
}

fn path_parameters(owner: &Value) -> impl Iterator<Item = &str> {
    owner
        .get("parameters")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|parameter| parameter.get("in").and_then(Value::as_str) == Some("path"))
        .filter_map(|parameter| parameter.get("name").and_then(Value::as_str))
}

/// Whether `path` has `{name}`, or `{*name}` as axum writes a wildcard.
fn has_placeholder(path: &str, name: &str) -> bool {
    path.split('{')
        .skip(1)
        .filter_map(|rest| rest.split_once('}'))
        .any(|(placeholder, _)| placeholder.strip_prefix('*').unwrap_or(placeholder) == name)
}
