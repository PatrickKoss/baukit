//! Removes personal data and secrets from query results before they reach a terminal, a transcript
//! or the evidence log: emails, bearer and API tokens, cookies, and the identifier fields that
//! `docs/platform/telemetry-spec.md` keeps out of labels (user, subject, owner, tenant, device).

use anyhow::{Context, Result};
use regex::Regex;
use serde_json::Value;

pub const REDACTED: &str = "[redacted]";

const SENSITIVE_KEYS: &[&str] = &[
    "email",
    "user_id",
    "userid",
    "user",
    "enduser_id",
    "subject",
    "sub",
    "owner",
    "owner_id",
    "tenant_id",
    "device_id",
    "token",
    "access_token",
    "refresh_token",
    "id_token",
    "push_token",
    "authorization",
    "http_request_header_authorization",
    "cookie",
    "set_cookie",
    "password",
    "secret",
    "client_secret",
    "api_key",
];

/// The compiled text patterns, in the order they apply.
pub struct Redactor {
    patterns: Vec<(Regex, &'static str)>,
}

impl Redactor {
    /// # Errors
    ///
    /// Returns an error if a built-in pattern does not compile.
    pub fn new() -> Result<Self> {
        let sources: &[(&str, &'static str)] = &[
            (
                r"(?i)\b(set-cookie|cookie)(\s*[:=]\s*)[^\n]*",
                "${1}${2}[redacted]",
            ),
            (r"(?i)\bbearer\s+[A-Za-z0-9._~+/=-]+", "Bearer [redacted]"),
            (
                r"\beyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]*",
                REDACTED,
            ),
            (
                r"\b(?:[spr]k_(?:live|test)_[A-Za-z0-9]+|gh[pousr]_[A-Za-z0-9]{20,}|xox[abpr]-[A-Za-z0-9-]+)",
                REDACTED,
            ),
            (
                r#"(?i)\b(api[_-]?key|(?:access|refresh|id|push)[_-]?token|token|password|secret|client[_-]?secret|user[_-]?id|owner[_-]?id|tenant[_-]?id|device[_-]?id|subject|email)(["']?\s*[:=]\s*["']?)[^\s"'&,;}]+"#,
                "${1}${2}[redacted]",
            ),
            (r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}", "[email]"),
        ];
        let patterns = sources
            .iter()
            .map(|(source, replacement)| {
                Regex::new(source)
                    .with_context(|| format!("redaction pattern {source}"))
                    .map(|regex| (regex, *replacement))
            })
            .collect::<Result<_>>()?;
        Ok(Self { patterns })
    }

    #[must_use]
    pub fn text(&self, text: &str) -> String {
        self.patterns
            .iter()
            .fold(text.to_owned(), |redacted, (pattern, replacement)| {
                pattern.replace_all(&redacted, *replacement).into_owned()
            })
    }

    /// `value` with sensitive keys blanked and every string run through [`Redactor::text`].
    ///
    /// OTLP attributes (`{"key": "enduser.id", "value": {...}}`) count as keyed by their `key`.
    #[must_use]
    pub fn value(&self, value: &Value) -> Value {
        match value {
            Value::String(text) => Value::String(self.text(text)),
            Value::Array(items) => {
                Value::Array(items.iter().map(|item| self.value(item)).collect())
            }
            Value::Object(map) => {
                if let Some(Value::String(key)) = map.get("key")
                    && is_sensitive(key)
                    && map.contains_key("value")
                {
                    let mut kept = map.clone();
                    kept.insert("value".to_owned(), Value::String(REDACTED.to_owned()));
                    return Value::Object(kept);
                }
                Value::Object(
                    map.iter()
                        .map(|(key, item)| {
                            let item = if is_sensitive(key) {
                                Value::String(REDACTED.to_owned())
                            } else {
                                self.value(item)
                            };
                            (key.clone(), item)
                        })
                        .collect(),
                )
            }
            other => other.clone(),
        }
    }
}

fn is_sensitive(key: &str) -> bool {
    let normalized = key.to_ascii_lowercase().replace(['-', '.'], "_");
    SENSITIVE_KEYS.contains(&normalized.as_str())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn observe_redacts_text() {
        let redactor = Redactor::new().unwrap();
        let line = "login ana@example.com Authorization: Bearer abc.def-1 token=s3cr3t \
            Cookie: session=1; theme=dark";
        let redacted = redactor.text(line);
        assert_eq!(
            redacted,
            "login [email] Authorization: Bearer [redacted] token=[redacted] Cookie: [redacted]"
        );
    }

    #[test]
    fn observe_redacts_keys_and_otlp_attributes() {
        let redactor = Redactor::new().unwrap();
        let value = json!({
            "labels": {"service": "api", "user_id": "42"},
            "attributes": [
                {"key": "enduser.id", "value": {"stringValue": "u-42"}},
                {"key": "http.route", "value": {"stringValue": "/users/{id}"}}
            ]
        });
        assert_eq!(
            redactor.value(&value),
            json!({
                "labels": {"service": "api", "user_id": "[redacted]"},
                "attributes": [
                    {"key": "enduser.id", "value": "[redacted]"},
                    {"key": "http.route", "value": {"stringValue": "/users/{id}"}}
                ]
            })
        );
    }
}
