use std::{fmt, sync::LazyLock};

use jiff::Timestamp;
use regex::Regex;
use serde_json::{Map, Value};

const LEVELS: [&str; 5] = ["TRACE", "DEBUG", "INFO", "WARN", "ERROR"];
const TRACE_ID_HEX_LEN: usize = 32;
const SPAN_ID_HEX_LEN: usize = 16;

static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}")
        .expect("email regex is valid")
});
static BEARER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bbearer\s+[A-Za-z0-9._~+/=-]+").expect("bearer regex is valid")
});
static JWT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"eyJ[A-Za-z0-9_-]+\.eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]*").expect("JWT regex is valid")
});

/// Captured JSON log lines that break telemetry spec section 3.
#[derive(Debug, Eq, PartialEq, thiserror::Error)]
pub struct LogHygieneError {
    /// One entry per broken rule, naming the line index and field, never the value.
    pub violations: Vec<String>,
}

impl fmt::Display for LogHygieneError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(formatter, "log hygiene failed:")?;
        for violation in &self.violations {
            writeln!(formatter, "- {violation}")?;
        }
        Ok(())
    }
}

/// Checks captured JSON log lines against telemetry spec section 3.
///
/// Every line needs an RFC 3339 `timestamp`, an upper-case `level`, a
/// `message` and a non-empty `target`. `trace_id` and `span_id` appear
/// together and are valid W3C ids. No string value anywhere in a line may
/// look like an email address, a bearer credential or a JWT. An empty
/// capture fails, so a test that captured nothing cannot pass.
///
/// # Errors
///
/// Returns every violation found. Messages name the line and field, not the
/// offending value.
pub fn check_log_hygiene(lines: &[Value]) -> Result<(), LogHygieneError> {
    let mut violations = Vec::new();
    if lines.is_empty() {
        violations.push("no log lines were captured".to_owned());
    }
    for (index, line) in lines.iter().enumerate() {
        let Some(fields) = line.as_object() else {
            violations.push(format!("line {index} is not a JSON object"));
            continue;
        };
        check_required_fields(index, fields, &mut violations);
        check_trace_ids(index, fields, &mut violations);
        scan_values(index, "", line, &mut violations);
    }
    if violations.is_empty() {
        Ok(())
    } else {
        Err(LogHygieneError { violations })
    }
}

/// Panics with every violation [`check_log_hygiene`] finds.
pub fn assert_log_hygiene(lines: &[Value]) {
    if let Err(error) = check_log_hygiene(lines) {
        panic!("{error}");
    }
}

fn check_required_fields(index: usize, fields: &Map<String, Value>, violations: &mut Vec<String>) {
    match fields.get("timestamp").and_then(Value::as_str) {
        Some(timestamp) if timestamp.parse::<Timestamp>().is_ok() => {}
        Some(_) => violations.push(format!("line {index}: `timestamp` is not RFC 3339")),
        None => violations.push(format!("line {index}: `timestamp` is missing")),
    }
    match fields.get("level").and_then(Value::as_str) {
        Some(level) if LEVELS.contains(&level) => {}
        Some(_) => violations.push(format!("line {index}: `level` is not a tracing level")),
        None => violations.push(format!("line {index}: `level` is missing")),
    }
    if fields.get("message").and_then(Value::as_str).is_none() {
        violations.push(format!("line {index}: `message` is missing"));
    }
    if fields
        .get("target")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
    {
        violations.push(format!("line {index}: `target` is missing"));
    }
}

fn check_trace_ids(index: usize, fields: &Map<String, Value>, violations: &mut Vec<String>) {
    let trace_id = fields.get("trace_id");
    let span_id = fields.get("span_id");
    match (trace_id, span_id) {
        (None, None) => {}
        (Some(trace_id), Some(span_id)) => {
            if !is_w3c_id(trace_id, TRACE_ID_HEX_LEN) {
                violations.push(format!("line {index}: `trace_id` is not a W3C trace id"));
            }
            if !is_w3c_id(span_id, SPAN_ID_HEX_LEN) {
                violations.push(format!("line {index}: `span_id` is not a W3C span id"));
            }
        }
        _ => violations.push(format!(
            "line {index}: `trace_id` and `span_id` must appear together"
        )),
    }
}

fn is_w3c_id(value: &Value, length: usize) -> bool {
    value.as_str().is_some_and(|id| {
        id.len() == length
            && id
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
            && id.bytes().any(|byte| byte != b'0')
    })
}

fn scan_values(index: usize, path: &str, value: &Value, violations: &mut Vec<String>) {
    match value {
        Value::String(text) => {
            for (kind, pattern) in [
                ("an email address", &*EMAIL),
                ("a bearer credential", &*BEARER),
                ("a JWT", &*JWT),
            ] {
                if pattern.is_match(text) {
                    violations.push(format!("line {index}: `{path}` holds {kind}"));
                }
            }
        }
        Value::Array(items) => {
            for (position, item) in items.iter().enumerate() {
                scan_values(index, &format!("{path}[{position}]"), item, violations);
            }
        }
        Value::Object(fields) => {
            for (name, item) in fields {
                let nested = if path.is_empty() {
                    name.clone()
                } else {
                    format!("{path}.{name}")
                };
                scan_values(index, &nested, item, violations);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn line(message: &str) -> Value {
        json!({
            "timestamp": "2026-12-01T10:00:00.000000000Z",
            "level": "INFO",
            "target": "orders_api",
            "message": message,
            "request_id": "req-1",
            "trace_id": "4bf92f3577b34da6a3ce929d0e0e4736",
            "span_id": "00f067aa0ba902b7",
        })
    }

    fn violations(lines: &[Value]) -> Vec<String> {
        check_log_hygiene(lines)
            .err()
            .map(|error| error.violations)
            .unwrap_or_default()
    }

    #[test]
    fn spec_conformant_lines_pass() {
        assert_eq!(check_log_hygiene(&[line("request completed")]), Ok(()));
    }

    #[test]
    fn an_empty_capture_fails() {
        assert_eq!(violations(&[]), ["no log lines were captured"]);
    }

    #[test]
    fn missing_spec_fields_fail() {
        let found = violations(&[json!({"message": "x", "level": "loud"})]);
        assert_eq!(
            found,
            [
                "line 0: `timestamp` is missing",
                "line 0: `level` is not a tracing level",
                "line 0: `target` is missing",
            ]
        );
    }

    #[test]
    fn a_trace_id_without_a_span_id_fails() {
        let mut broken = line("x");
        broken
            .as_object_mut()
            .map(|fields| fields.remove("span_id"));
        assert_eq!(
            violations(&[broken]),
            ["line 0: `trace_id` and `span_id` must appear together"]
        );
    }

    #[test]
    fn an_all_zero_trace_id_fails() {
        let mut broken = line("x");
        broken["trace_id"] = json!("00000000000000000000000000000000");
        assert_eq!(
            violations(&[broken]),
            ["line 0: `trace_id` is not a W3C trace id"]
        );
    }

    #[test]
    fn an_email_anywhere_in_a_line_fails_without_echoing_it() {
        let mut leaky = line("x");
        leaky["owner"] = json!({"contact": ["alice.smith@example.org"]});
        let found = violations(&[line("clean"), leaky]);
        assert_eq!(found, ["line 1: `owner.contact[0]` holds an email address"]);
        assert!(!format!("{found:?}").contains("alice"));
    }

    #[test]
    fn a_bearer_credential_in_the_message_fails() {
        assert_eq!(
            violations(&[line("calling with Authorization: Bearer abc.def-123")]),
            ["line 0: `message` holds a bearer credential"]
        );
    }

    #[test]
    fn a_jwt_fails() {
        let token = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ1c2VyIn0.c2lnbmF0dXJl";
        let mut leaky = line("x");
        leaky["error"] = json!(format!("token {token} expired"));
        assert_eq!(violations(&[leaky]), ["line 0: `error` holds a JWT"]);
    }

    #[test]
    fn route_templates_and_ids_are_not_mistaken_for_secrets() {
        let mut clean = line("request completed");
        clean["route"] = json!("/items/{id}");
        clean["job_id"] = json!("0b5c4c0e-6a8f-4e8e-9c55-7d1c1c5d2e11");
        assert_eq!(check_log_hygiene(&[clean]), Ok(()));
    }
}
