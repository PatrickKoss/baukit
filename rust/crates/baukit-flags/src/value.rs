use serde_json::Value;

/// A Rust type a flag can resolve to.
///
/// Implemented for `bool`, `String`, `i64`, `f64` and `serde_json::Value`, the
/// OpenFeature flag types.
pub trait FlagType: Sized + Send + Sync + 'static {
    /// The OpenFeature type name, such as `boolean`.
    const TYPE_NAME: &'static str;

    /// Reads the value from its JSON form, or `None` when the JSON has another type.
    fn from_json(value: &Value) -> Option<Self>;
}

impl FlagType for bool {
    const TYPE_NAME: &'static str = "boolean";

    fn from_json(value: &Value) -> Option<Self> {
        value.as_bool()
    }
}

impl FlagType for String {
    const TYPE_NAME: &'static str = "string";

    fn from_json(value: &Value) -> Option<Self> {
        value.as_str().map(str::to_owned)
    }
}

impl FlagType for i64 {
    const TYPE_NAME: &'static str = "integer";

    fn from_json(value: &Value) -> Option<Self> {
        value.as_i64()
    }
}

impl FlagType for f64 {
    const TYPE_NAME: &'static str = "float";

    fn from_json(value: &Value) -> Option<Self> {
        value.as_f64()
    }
}

impl FlagType for Value {
    const TYPE_NAME: &'static str = "object";

    fn from_json(value: &Value) -> Option<Self> {
        value.is_object().then(|| value.clone())
    }
}

/// A default that a generated flag constant can hold in a `const`.
///
/// `&'static str` stands in for `String`, so `baukit generate flags` can emit
/// `pub const CHECKOUT_COPY: FlagKey<&str> = FlagKey::new("checkout-copy", "old");`.
pub trait FlagDefault: Copy + Send + Sync {
    /// The type the flag resolves to.
    type Value: FlagType;

    /// Turns the const default into the resolved type.
    fn into_value(self) -> Self::Value;
}

impl FlagDefault for bool {
    type Value = Self;

    fn into_value(self) -> Self {
        self
    }
}

impl FlagDefault for i64 {
    type Value = Self;

    fn into_value(self) -> Self {
        self
    }
}

impl FlagDefault for f64 {
    type Value = Self;

    fn into_value(self) -> Self {
        self
    }
}

impl FlagDefault for &'static str {
    type Value = String;

    fn into_value(self) -> String {
        self.to_owned()
    }
}

/// A declared flag: its key and the value the code uses when evaluation fails.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlagKey<D> {
    key: &'static str,
    default: D,
}

impl<D: FlagDefault> FlagKey<D> {
    /// Declares a flag with its key and typed default.
    #[must_use]
    pub const fn new(key: &'static str, default: D) -> Self {
        Self { key, default }
    }

    /// The flag key.
    #[must_use]
    pub const fn key(&self) -> &'static str {
        self.key
    }

    /// The typed default.
    #[must_use]
    pub fn default_value(&self) -> D::Value {
        self.default.into_value()
    }
}
