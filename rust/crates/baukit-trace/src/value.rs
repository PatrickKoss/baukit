use std::collections::BTreeMap;

/// A trace value. The schema has no null and no float, so neither has a variant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TraceValue {
    Str(String),
    Int(i64),
    Bool(bool),
    List(Vec<TraceValue>),
    Map(TraceMap),
}

/// An object whose keys encode in byte order. Keys are validated when encoded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TraceMap(BTreeMap<String, TraceValue>);

impl TraceMap {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `key`; a repeated key keeps the last value.
    #[must_use]
    pub fn with(mut self, key: impl Into<String>, value: impl Into<TraceValue>) -> Self {
        self.insert(key, value);
        self
    }

    pub fn insert(&mut self, key: impl Into<String>, value: impl Into<TraceValue>) {
        self.0.insert(key.into(), value.into());
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &TraceValue)> {
        self.0.iter().map(|(key, value)| (key.as_str(), value))
    }
}

impl<K: Into<String>, V: Into<TraceValue>> FromIterator<(K, V)> for TraceMap {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(iter: I) -> Self {
        Self(
            iter.into_iter()
                .map(|(key, value)| (key.into(), value.into()))
                .collect(),
        )
    }
}

impl From<&str> for TraceValue {
    fn from(value: &str) -> Self {
        Self::Str(value.to_owned())
    }
}

impl From<String> for TraceValue {
    fn from(value: String) -> Self {
        Self::Str(value)
    }
}

impl From<&String> for TraceValue {
    fn from(value: &String) -> Self {
        Self::Str(value.clone())
    }
}

impl From<bool> for TraceValue {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

macro_rules! lossless_int {
    ($($int:ty),*) => {$(
        impl From<$int> for TraceValue {
            fn from(value: $int) -> Self {
                Self::Int(i64::from(value))
            }
        }
    )*};
}

lossless_int!(i8, i16, i32, i64, u8, u16, u32);

impl From<TraceMap> for TraceValue {
    fn from(value: TraceMap) -> Self {
        Self::Map(value)
    }
}

impl<T: Into<TraceValue>> From<Vec<T>> for TraceValue {
    fn from(value: Vec<T>) -> Self {
        Self::List(value.into_iter().map(Into::into).collect())
    }
}
