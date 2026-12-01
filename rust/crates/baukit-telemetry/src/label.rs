//! Metric label values with bounded cardinality.

use std::borrow::Cow;

/// A metric label value from a set the code bounds.
///
/// `baukit check operability` accepts only string literals, constants and `.as_str()` /
/// `.as_label()` calls as label values, so a runtime string reaches a metric only through this
/// type. Each constructor names where the bound comes from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MetricLabel(Cow<'static, str>);

impl MetricLabel {
    /// A value written in code, such as a registered job kind or queue name.
    #[must_use]
    pub const fn fixed(value: &'static str) -> Self {
        Self(Cow::Borrowed(value))
    }

    /// A runtime value from a set that configuration, routing or a protocol bounds: a route
    /// template, a configured destination or scope, an HTTP status code, the build version.
    /// Never an id, user input or text formatted from them.
    #[must_use]
    pub fn bounded(value: impl Into<Cow<'static, str>>) -> Self {
        Self(value.into())
    }

    /// The value as text, for logs and accessors.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The value to pass to `counter!`, `gauge!` or `histogram!`.
    #[must_use]
    pub fn as_label(&self) -> Cow<'static, str> {
        self.0.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_and_configured_values_keep_their_text() {
        assert_eq!(MetricLabel::fixed("success").as_label(), "success");
        assert_eq!(
            MetricLabel::bounded(String::from("/items/{id}")).as_label(),
            "/items/{id}"
        );
    }
}
