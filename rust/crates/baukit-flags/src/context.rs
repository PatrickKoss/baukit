use std::collections::BTreeMap;

use serde_json::{Map, Value};

/// The subject and attributes a flag is evaluated for.
///
/// Mirrors the OpenFeature evaluation context: an optional targeting key, such
/// as a user id, and free-form attributes that targeting rules read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EvaluationContext {
    targeting_key: Option<String>,
    attributes: BTreeMap<String, Value>,
}

impl EvaluationContext {
    /// An empty context.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A context for one subject, such as a user id.
    #[must_use]
    pub fn for_subject(targeting_key: impl Into<String>) -> Self {
        Self {
            targeting_key: Some(targeting_key.into()),
            attributes: BTreeMap::new(),
        }
    }

    /// Adds an attribute. A later value for the same name replaces the earlier one.
    #[must_use]
    pub fn with_attribute(mut self, name: impl Into<String>, value: impl Into<Value>) -> Self {
        self.attributes.insert(name.into(), value.into());
        self
    }

    /// The targeting key, if one is set.
    #[must_use]
    pub fn targeting_key(&self) -> Option<&str> {
        self.targeting_key.as_deref()
    }

    /// The attributes, by name.
    #[must_use]
    pub const fn attributes(&self) -> &BTreeMap<String, Value> {
        &self.attributes
    }

    /// The OFREP `context` object: the attributes plus `targetingKey`.
    pub(crate) fn to_ofrep(&self) -> Value {
        let mut object: Map<String, Value> = self
            .attributes
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        if let Some(key) = &self.targeting_key {
            object.insert("targetingKey".to_owned(), Value::String(key.clone()));
        }
        Value::Object(object)
    }
}
