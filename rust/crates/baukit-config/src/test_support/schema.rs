//! Finds the settings a configuration type reads by asking its `Deserialize` implementation.
//!
//! Serde exposes the fields of one struct at a time, so each call follows one path and stops at
//! its end with what the type asked for there.

use std::{cell::Cell, fmt};

use serde::{
    Deserializer,
    de::{
        self, DeserializeOwned, DeserializeSeed, MapAccess, Visitor,
        value::{MapDeserializer, StrDeserializer},
    },
    forward_to_deserialize_any,
};

const UNKNOWN_NAME: &str = "baukit-probe";

/// What a type reads at one path.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Shape {
    Section(Vec<String>),
    Map,
    Bool,
    Integer,
    Float,
    Text,
    Choice(Vec<String>),
    List,
    /// An enum whose `tag` key selects which further keys it reads.
    Tagged {
        tag: String,
        variants: Vec<Variant>,
    },
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Variant {
    pub(super) name: String,
    pub(super) fields: Vec<String>,
}

pub(super) fn shape_at<T: DeserializeOwned>(path: &[String]) -> Shape {
    let found = Cell::new(Shape::Unknown);
    let stopped = T::deserialize(Trace {
        path,
        target: Target::Record(&found),
    });
    if matches!(stopped, Err(TraceError::SelfDescribing)) {
        return tagged_at::<T>(path).unwrap_or(Shape::Unknown);
    }
    found.into_inner()
}

fn tagged_at<T: DeserializeOwned>(path: &[String]) -> Option<Shape> {
    let TraceError::MissingField(tag) = offer::<T>(path, &[])? else {
        return None;
    };
    let unknown = [(tag.to_owned(), UNKNOWN_NAME.to_owned())];
    let TraceError::UnknownVariant(variants) = offer::<T>(path, &unknown)? else {
        return None;
    };
    Some(Shape::Tagged {
        tag: tag.to_owned(),
        variants: variants
            .iter()
            .map(|name| Variant {
                name: (*name).to_owned(),
                fields: variant_fields::<T>(path, tag, name),
            })
            .collect(),
    })
}

/// A variant names all its fields when it refuses an unknown one, and otherwise one missing
/// field at a time.
fn variant_fields<T: DeserializeOwned>(path: &[String], tag: &str, variant: &str) -> Vec<String> {
    let selected = (tag.to_owned(), variant.to_owned());
    let probe = [
        selected.clone(),
        (UNKNOWN_NAME.to_owned(), UNKNOWN_NAME.to_owned()),
    ];
    if let Some(TraceError::UnknownField(fields)) = offer::<T>(path, &probe) {
        return fields.iter().map(|field| (*field).to_owned()).collect();
    }
    let mut settings = vec![selected];
    let mut fields = Vec::new();
    while let Some(TraceError::MissingField(field)) = offer::<T>(path, &settings) {
        if fields.iter().any(|known| known == field) {
            break;
        }
        fields.push(field.to_owned());
        settings.push((field.to_owned(), UNKNOWN_NAME.to_owned()));
    }
    fields
}

/// Deserializes with `settings` as the table at `path`, and returns the refusal.
fn offer<T: DeserializeOwned>(
    path: &[String],
    settings: &[(String, String)],
) -> Option<TraceError> {
    T::deserialize(Trace {
        path,
        target: Target::Offer(settings),
    })
    .err()
}

#[derive(Clone, Copy)]
enum Target<'a> {
    Record(&'a Cell<Shape>),
    Offer(&'a [(String, String)]),
}

#[derive(Clone, Copy)]
struct Trace<'a> {
    path: &'a [String],
    target: Target<'a>,
}

impl Trace<'_> {
    fn record<V>(self, shape: Shape) -> Result<V, TraceError> {
        if let (true, Target::Record(found)) = (self.path.is_empty(), self.target) {
            found.set(shape);
        }
        Err(TraceError::Stopped)
    }

    fn descend<'de, V: Visitor<'de>>(
        self,
        shape: Shape,
        visitor: V,
    ) -> Result<V::Value, TraceError> {
        let Some((key, rest)) = self.path.split_first() else {
            return self.record(shape);
        };
        visitor.visit_map(OneEntry {
            key: Some(key),
            value: Trace { path: rest, ..self },
        })
    }
}

macro_rules! record {
    ($shape:ident: $($method:ident)*) => {
        $(fn $method<V: Visitor<'de>>(self, _visitor: V) -> Result<V::Value, TraceError> {
            self.record(Shape::$shape)
        })*
    };
}

impl<'de> Deserializer<'de> for Trace<'_> {
    type Error = TraceError;

    record!(Bool: deserialize_bool);
    record!(Integer: deserialize_i8 deserialize_i16 deserialize_i32 deserialize_i64 deserialize_i128
        deserialize_u8 deserialize_u16 deserialize_u32 deserialize_u64 deserialize_u128);
    record!(Float: deserialize_f32 deserialize_f64);
    record!(Text: deserialize_char deserialize_str deserialize_string);
    record!(List: deserialize_seq);

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, TraceError> {
        match (self.path.is_empty(), self.target) {
            (true, Target::Offer(settings)) => visitor.visit_map(MapDeserializer::new(
                settings
                    .iter()
                    .map(|(key, value)| (key.as_str(), value.as_str())),
            )),
            (true, Target::Record(_)) => Err(TraceError::SelfDescribing),
            (false, _) => Err(TraceError::Stopped),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, TraceError> {
        visitor.visit_some(self)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, TraceError> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        _len: usize,
        _visitor: V,
    ) -> Result<V::Value, TraceError> {
        self.record(Shape::List)
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _len: usize,
        _visitor: V,
    ) -> Result<V::Value, TraceError> {
        self.record(Shape::List)
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, TraceError> {
        self.descend(Shape::Map, visitor)
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, TraceError> {
        self.descend(Shape::Section(owned(fields)), visitor)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        variants: &'static [&'static str],
        _visitor: V,
    ) -> Result<V::Value, TraceError> {
        self.record(Shape::Choice(owned(variants)))
    }

    forward_to_deserialize_any! {
        bytes byte_buf unit unit_struct identifier ignored_any
    }
}

fn owned(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

struct OneEntry<'a> {
    key: Option<&'a str>,
    value: Trace<'a>,
}

impl<'de> MapAccess<'de> for OneEntry<'_> {
    type Error = TraceError;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, TraceError> {
        self.key
            .take()
            .map(|key| seed.deserialize(StrDeserializer::new(key)))
            .transpose()
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> Result<V::Value, TraceError> {
        seed.deserialize(self.value)
    }
}

/// Keeps the parts of a serde error that describe the type.
#[derive(Debug)]
enum TraceError {
    MissingField(&'static str),
    UnknownVariant(&'static [&'static str]),
    UnknownField(&'static [&'static str]),
    SelfDescribing,
    Stopped,
}

impl fmt::Display for TraceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for TraceError {}

impl de::Error for TraceError {
    fn custom<T: fmt::Display>(_message: T) -> Self {
        Self::Stopped
    }

    fn missing_field(field: &'static str) -> Self {
        Self::MissingField(field)
    }

    fn unknown_variant(_variant: &str, expected: &'static [&'static str]) -> Self {
        Self::UnknownVariant(expected)
    }

    fn unknown_field(_field: &str, expected: &'static [&'static str]) -> Self {
        Self::UnknownField(expected)
    }
}
