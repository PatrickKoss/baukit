//! Reads Kubernetes manifests, chart values and Helm templates into one tree.

use std::{fmt, sync::LazyLock};

use regex::Regex;
use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, SeqAccess, Visitor},
};

const PATCH_KEY: &str = "patch";
const TEMPLATED: &str = "templated";
static ACTION: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"(?s)\{\{.*?\}\}"));

/// A YAML value whose mappings keep repeated keys: both branches of a Helm `if` stay readable once
/// the template actions are gone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Node {
    Scalar(String),
    List(Vec<Node>),
    Map(Vec<(String, Node)>),
}

impl Node {
    pub(super) fn entries(&self) -> &[(String, Self)] {
        match self {
            Self::Map(entries) => entries,
            _ => &[],
        }
    }

    pub(super) fn items(&self) -> &[Self] {
        match self {
            Self::List(items) => items,
            _ => &[],
        }
    }

    pub(super) fn get(&self, key: &str) -> Option<&Self> {
        self.entries()
            .iter()
            .find_map(|(name, value)| (name == key).then_some(value))
    }

    /// The mapping under `key`; a scalar or a list there does not count.
    pub(super) fn map(&self, key: &str) -> Option<&Self> {
        self.get(key).filter(|value| matches!(value, Self::Map(_)))
    }

    /// The text under `key`, unless it is blank.
    pub(super) fn text(&self, key: &str) -> Option<&str> {
        match self.get(key) {
            Some(Self::Scalar(text)) if !text.trim().is_empty() => Some(text),
            _ => None,
        }
    }

    /// Calls `visit` for this node and every node below it, each with the key it sits under. A
    /// kustomize `patch` string is read as YAML, and the value of a JSON patch operation sits under
    /// the last named segment of its path.
    pub(super) fn walk<'a>(&'a self, key: &'a str, visit: &mut impl FnMut(&'a str, &'a Self)) {
        visit(key, self);
        match self {
            Self::Scalar(_) => {}
            Self::List(items) => items.iter().for_each(|item| item.walk(key, visit)),
            Self::Map(entries) => {
                let target = self.patched_key();
                for (name, value) in entries {
                    let under = if name == "value" {
                        target.unwrap_or(name)
                    } else {
                        name
                    };
                    value.walk(under, visit);
                }
            }
        }
    }

    fn patched_key(&self) -> Option<&str> {
        self.text("op")?;
        self.text("path")?
            .rsplit('/')
            .find(|segment| *segment != "-" && segment.parse::<usize>().is_err())
    }

    fn expand_patches(self) -> Self {
        match self {
            Self::Scalar(_) => self,
            Self::List(items) => Self::List(items.into_iter().map(Self::expand_patches).collect()),
            Self::Map(entries) => Self::Map(
                entries
                    .into_iter()
                    .map(|(key, value)| {
                        let value = match value {
                            Self::Scalar(text) if key == PATCH_KEY => {
                                documents(&text).map_or(Self::Scalar(text), Self::List)
                            }
                            other => other.expand_patches(),
                        };
                        (key, value)
                    })
                    .collect(),
            ),
        }
    }
}

/// The documents of a YAML file, or `None` when one does not parse.
pub(super) fn documents(text: &str) -> Option<Vec<Node>> {
    let plain = without_actions(text);
    serde_yaml_ng::Deserializer::from_str(&plain)
        .map(|document| Node::deserialize(document).map(Node::expand_patches).ok())
        .collect()
}

/// Drops the Helm actions that fill a line of their own and replaces the others with a word.
fn without_actions(text: &str) -> String {
    let Ok(action) = ACTION.as_ref() else {
        return text.to_owned();
    };
    let mut plain = String::with_capacity(text.len());
    let mut cursor = 0;
    for found in action.find_iter(text) {
        plain.push_str(text.get(cursor..found.start()).unwrap_or_default());
        let before = text.get(..found.start()).unwrap_or_default();
        let after = text.get(found.end()..).unwrap_or_default();
        let line_start = before.rsplit('\n').next().unwrap_or_default();
        let line_end = after.split('\n').next().unwrap_or_default();
        let fills_line = line_start.trim().is_empty() && line_end.trim().is_empty();
        if !fills_line {
            plain.push_str(TEMPLATED);
        }
        cursor = found.end();
    }
    plain.push_str(text.get(cursor..).unwrap_or_default());
    plain
}

impl<'de> Deserialize<'de> for Node {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(NodeVisitor)
    }
}

struct NodeVisitor;

impl<'de> Visitor<'de> for NodeVisitor {
    type Value = Node;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a YAML value")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Node, E> {
        Ok(Node::Scalar(value.to_string()))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Node, E> {
        Ok(Node::Scalar(value.to_string()))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Node, E> {
        Ok(Node::Scalar(value.to_string()))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Node, E> {
        Ok(Node::Scalar(value.to_string()))
    }

    fn visit_str<E>(self, value: &str) -> Result<Node, E> {
        Ok(Node::Scalar(value.to_owned()))
    }

    fn visit_unit<E>(self) -> Result<Node, E> {
        Ok(Node::Scalar(String::new()))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<Node, A::Error> {
        let mut list = Vec::new();
        while let Some(item) = items.next_element()? {
            list.push(item);
        }
        Ok(Node::List(list))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<Node, A::Error> {
        let mut map = Vec::new();
        while let Some((key, value)) = entries.next_entry::<Node, Node>()? {
            if let Node::Scalar(key) = key {
                map.push((key, value));
            }
        }
        Ok(Node::Map(map))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_helm_template_keeps_both_branches_and_its_plain_fields() {
        let template = "spec:\n  {{- if .Values.a }}\n  image: {{ .Values.image | quote }}\n  {{- else }}\n  image: fixed\n  {{- end }}\n  {{- toYaml\n      .Values.b | nindent 2 }}\n";
        assert_eq!(
            documents(template),
            Some(vec![Node::Map(vec![(
                "spec".to_owned(),
                Node::Map(vec![
                    ("image".to_owned(), Node::Scalar("templated".to_owned())),
                    ("image".to_owned(), Node::Scalar("fixed".to_owned())),
                ])
            )])])
        );
    }

    #[test]
    fn a_json_patch_value_sits_under_the_key_it_patches() {
        let kustomization = "patches:\n  - patch: |-\n      - op: add\n        path: /spec/containers/0/envFrom/-\n        value:\n          secretRef: {name: runtime}\n";
        let found = documents(kustomization).unwrap_or_default();
        let mut keys = Vec::new();
        for document in &found {
            document.walk("", &mut |key, node| {
                if node.map("secretRef").is_some() {
                    keys.push(key);
                }
            });
        }
        assert_eq!(keys, ["envFrom"]);
    }
}
