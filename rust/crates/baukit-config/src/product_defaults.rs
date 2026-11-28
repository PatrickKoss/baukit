use config::{Map as ConfigMap, Source, Value};
use serde::Serialize;

use crate::{LoadError, STANDARD_KEYS, json_to_config_value};

const ORIGIN: &str = "product defaults";

/// The serialized `T::default()`, added below the file and environment sources.
#[derive(Clone, Debug, Default)]
pub(crate) struct ProductDefaults(ConfigMap<String, Value>);

impl ProductDefaults {
    pub(crate) fn of<T: Default + Serialize>() -> Result<Self, LoadError> {
        let serialized = serde_json::to_value(T::default()).map_err(LoadError::ProductDefaults)?;
        let serde_json::Value::Object(mut table) = serialized else {
            return Ok(Self::default());
        };
        for key in STANDARD_KEYS {
            table.remove(key);
        }
        let origin = Some(ORIGIN.to_owned());
        Ok(Self(
            table
                .into_iter()
                .filter_map(|(key, value)| {
                    without_nulls(value)
                        .map(|value| (key, json_to_config_value(value, origin.as_ref())))
                })
                .collect(),
        ))
    }
}

impl Source for ProductDefaults {
    fn clone_into_box(&self) -> Box<dyn Source + Send + Sync> {
        Box::new(self.clone())
    }

    fn collect(&self) -> Result<ConfigMap<String, Value>, config::ConfigError> {
        Ok(self.0.clone())
    }
}

/// Drops `null` object members so absent options fall back to serde defaults
/// instead of reaching `deserialize_with` helpers as a unit value.
fn without_nulls(value: serde_json::Value) -> Option<serde_json::Value> {
    match value {
        serde_json::Value::Null => None,
        serde_json::Value::Object(members) => Some(serde_json::Value::Object(
            members
                .into_iter()
                .filter_map(|(key, value)| without_nulls(value).map(|value| (key, value)))
                .collect(),
        )),
        other => Some(other),
    }
}
