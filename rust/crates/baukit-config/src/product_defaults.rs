use std::fmt;

use config::{Map as ConfigMap, Source, Value};
use serde::{
    Serialize,
    de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor},
};

use crate::{LoadError, STANDARD_KEYS, json_to_config_value};

const ORIGIN: &str = "product defaults";

/// The serialized `T::default()`, added below the file and environment sources.
#[derive(Clone, Debug, Default)]
pub(crate) struct ProductDefaults(ConfigMap<String, Value>);

impl ProductDefaults {
    pub(crate) fn of<T: Default + Serialize>() -> Result<Self, LoadError> {
        let serialized = serialize_without_duplicates(&T::default())?;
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

/// Serializes through JSON text so every emitted key is seen. `serde_json::Value`
/// keeps only the last of two equal keys, which happens when a flattened section
/// repeats a field of its parent.
fn serialize_without_duplicates<T: Serialize>(value: &T) -> Result<serde_json::Value, LoadError> {
    let text = serde_json::to_string(value).map_err(LoadError::ProductDefaults)?;
    let mut deserializer = serde_json::Deserializer::from_str(&text);
    UniqueKeys { path: "" }
        .deserialize(&mut deserializer)
        .map_err(LoadError::ProductDefaults)
}

struct UniqueKeys<'a> {
    path: &'a str,
}

impl UniqueKeys<'_> {
    fn child(&self, key: &str) -> String {
        if self.path.is_empty() {
            key.to_owned()
        } else {
            format!("{}.{key}", self.path)
        }
    }
}

impl<'de> DeserializeSeed<'de> for UniqueKeys<'_> {
    type Value = serde_json::Value;

    fn deserialize<D: de::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for UniqueKeys<'_> {
    type Value = serde_json::Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
        Ok(value.into())
    }

    fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
        Ok(value.into())
    }

    fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
        Ok(value.into())
    }

    fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E> {
        Ok(value.into())
    }

    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
        Ok(value.into())
    }

    fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
        Ok(value.into())
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(serde_json::Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut items = Vec::new();
        let mut index = 0_usize;
        while let Some(item) = seq.next_element_seed(UniqueKeys {
            path: &self.child(&index.to_string()),
        })? {
            items.push(item);
            index = index.saturating_add(1);
        }
        Ok(serde_json::Value::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut members = serde_json::Map::new();
        while let Some(key) = map.next_key::<String>()? {
            let path = self.child(&key);
            if members.contains_key(&key) {
                return Err(de::Error::custom(format!(
                    "`{path}` is serialized twice; a flattened section repeats this field"
                )));
            }
            let value = map.next_value_seed(UniqueKeys { path: &path })?;
            members.insert(key, value);
        }
        Ok(serde_json::Value::Object(members))
    }
}
