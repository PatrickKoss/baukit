use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

use crate::{
    context::EvaluationContext,
    result::{ErrorCode, FlagResult, Reason},
    value::FlagType,
};

/// Prefix of the environment variables that override static flags.
///
/// `BAUKIT_FLAG_NEW_CHECKOUT=true` overrides the key `new-checkout`: the name is
/// the key in upper case with `-` and `.` turned into `_`. The value is read as
/// JSON, and as a plain string when it is not JSON.
pub const ENV_PREFIX: &str = "BAUKIT_FLAG_";

const DISABLED_STATE: &str = "DISABLED";

#[derive(Debug, Clone, PartialEq)]
enum Entry {
    Value {
        value: Value,
        variant: Option<String>,
    },
    Disabled,
}

/// Flags fixed at startup: from pairs, a flagd flag file, or environment variables.
///
/// Products without flagd use this adapter. It ignores the evaluation context
/// and answers with reason [`Reason::Static`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StaticFlags {
    entries: BTreeMap<String, Entry>,
    overrides: BTreeMap<String, Value>,
}

/// A flagd flag file that could not be read.
#[derive(Debug, thiserror::Error)]
pub enum StaticFlagsError {
    /// The file is not valid flagd JSON.
    #[error("flag file is not valid flagd JSON")]
    Parse(#[source] serde_json::Error),
    /// A flag's `defaultVariant` names no variant.
    #[error("flag `{0}` has a defaultVariant that is not one of its variants")]
    MissingVariant(String),
}

#[derive(Deserialize)]
struct FlagFile {
    flags: BTreeMap<String, FlagDefinition>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FlagDefinition {
    state: String,
    variants: BTreeMap<String, Value>,
    default_variant: String,
}

impl StaticFlags {
    /// No flags: every evaluation returns the caller's default.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets one flag's value.
    #[must_use]
    pub fn with_value(mut self, key: impl Into<String>, value: impl Into<Value>) -> Self {
        self.entries.insert(
            key.into(),
            Entry::Value {
                value: value.into(),
                variant: None,
            },
        );
        self
    }

    /// Reads the default variant of every flag in a flagd flag file, such as
    /// the one `baukit generate flags` writes.
    ///
    /// # Errors
    ///
    /// Returns [`StaticFlagsError`] when the JSON does not parse or a default
    /// variant is missing.
    pub fn from_flagd_json(json: &str) -> Result<Self, StaticFlagsError> {
        let file: FlagFile = serde_json::from_str(json).map_err(StaticFlagsError::Parse)?;
        let mut flags = Self::new();
        for (key, definition) in file.flags {
            let entry = if definition.state == DISABLED_STATE {
                Entry::Disabled
            } else {
                let Some(value) = definition.variants.get(&definition.default_variant) else {
                    return Err(StaticFlagsError::MissingVariant(key));
                };
                Entry::Value {
                    value: value.clone(),
                    variant: Some(definition.default_variant),
                }
            };
            flags.entries.insert(key, entry);
        }
        Ok(flags)
    }

    /// Applies the [`ENV_PREFIX`] overrides among `vars`, such as `std::env::vars()`.
    #[must_use]
    pub fn with_env_overrides(mut self, vars: impl IntoIterator<Item = (String, String)>) -> Self {
        for (name, raw) in vars {
            let Some(suffix) = name.strip_prefix(ENV_PREFIX) else {
                continue;
            };
            let value = serde_json::from_str(&raw).unwrap_or(Value::String(raw));
            self.overrides.insert(suffix.to_owned(), value);
        }
        self
    }

    pub(crate) fn resolve<T: FlagType>(
        &self,
        key: &str,
        default: T,
        _context: &EvaluationContext,
    ) -> FlagResult<T> {
        let (value, variant) = match self.overrides.get(&env_suffix(key)) {
            Some(value) => (value, None),
            None => match self.entries.get(key) {
                Some(Entry::Value { value, variant }) => (value, variant.clone()),
                Some(Entry::Disabled) => {
                    return FlagResult::resolved(key, default, None, Reason::Disabled);
                }
                None => return FlagResult::failed(key, default, ErrorCode::FlagNotFound),
            },
        };
        match T::from_json(value) {
            Some(value) => FlagResult::resolved(key, value, variant, Reason::Static),
            None => FlagResult::failed(key, default, ErrorCode::TypeMismatch),
        }
    }
}

fn env_suffix(key: &str) -> String {
    key.chars()
        .map(|character| match character {
            '-' | '.' => '_',
            other => other.to_ascii_uppercase(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = r#"{
      "flags": {
        "new-checkout": {"state": "ENABLED", "variants": {"on": true, "off": false}, "defaultVariant": "on"},
        "banner": {"state": "DISABLED", "variants": {"a": "x"}, "defaultVariant": "a"}
      }
    }"#;

    #[test]
    fn reads_default_variants_from_a_flagd_file() -> Result<(), StaticFlagsError> {
        let flags = StaticFlags::from_flagd_json(FILE)?;
        let result = flags.resolve("new-checkout", false, &EvaluationContext::new());
        assert!(result.value);
        assert_eq!(result.variant.as_deref(), Some("on"));
        assert_eq!(result.reason, Reason::Static);
        let disabled = flags.resolve("banner", "default".to_owned(), &EvaluationContext::new());
        assert_eq!(disabled.value, "default");
        assert_eq!(disabled.reason, Reason::Disabled);
        Ok(())
    }

    #[test]
    fn unknown_keys_and_wrong_types_return_the_default_with_an_error() {
        let flags = StaticFlags::new().with_value("limit", 5);
        let missing = flags.resolve("other", 1_i64, &EvaluationContext::new());
        assert_eq!(
            (missing.value, missing.reason, missing.error_code),
            (1, Reason::Error, Some(ErrorCode::FlagNotFound))
        );
        let mismatch = flags.resolve("limit", true, &EvaluationContext::new());
        assert_eq!(
            (mismatch.value, mismatch.error_code),
            (true, Some(ErrorCode::TypeMismatch))
        );
    }

    #[test]
    fn environment_overrides_win() {
        let flags = StaticFlags::new()
            .with_value("new-checkout", false)
            .with_env_overrides([
                ("BAUKIT_FLAG_NEW_CHECKOUT".to_owned(), "true".to_owned()),
                ("BAUKIT_FLAG_COPY_TEXT".to_owned(), "hello".to_owned()),
                ("UNRELATED".to_owned(), "1".to_owned()),
            ]);
        assert!(
            flags
                .resolve("new-checkout", false, &EvaluationContext::new())
                .value
        );
        assert_eq!(
            flags
                .resolve("copy.text", String::new(), &EvaluationContext::new())
                .value,
            "hello"
        );
    }

    #[test]
    fn rejects_a_default_variant_that_does_not_exist() {
        let file = r#"{"flags":{"x":{"state":"ENABLED","variants":{"a":1},"defaultVariant":"b"}}}"#;
        assert!(matches!(
            StaticFlags::from_flagd_json(file),
            Err(StaticFlagsError::MissingVariant(key)) if key == "x"
        ));
    }
}
