use serde::Deserialize;

/// Attribute keys a client may send at the default level.
pub const DEFAULT_ATTRIBUTE_KEYS: [&str; 6] = [
    "exception.type",
    "component.name",
    "http.route",
    "app.version",
    "app.build",
    "request_id",
];

/// Attribute keys a client may send only during a support session at the `debug` level.
pub const DEBUG_ATTRIBUTE_KEYS: [&str; 3] = [
    "exception.message",
    "exception.stacktrace",
    "navigation.steps",
];

const DEFAULT_VALUES: ValueRule = ValueRule {
    max_chars: 256,
    multiline: false,
};
const DEBUG_VALUES: ValueRule = ValueRule {
    max_chars: 8_192,
    multiline: true,
};

#[derive(Clone, Copy)]
struct ValueRule {
    max_chars: usize,
    multiline: bool,
}
const TRACE_ID_HEX_LEN: usize = 32;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LogsRequest {
    #[serde(default)]
    resource_logs: Vec<ResourceLogs>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResourceLogs {
    #[serde(default)]
    scope_logs: Vec<ScopeLogs>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScopeLogs {
    #[serde(default)]
    log_records: Vec<LogRecord>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LogRecord {
    #[serde(default)]
    trace_id: Option<String>,
    #[serde(default)]
    attributes: Vec<KeyValue>,
}

#[derive(Debug, Deserialize)]
struct KeyValue {
    key: String,
    #[serde(default)]
    value: AnyValue,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AnyValue {
    #[serde(default)]
    string_value: Option<String>,
}

/// One client error report after the relay dropped everything outside the allowlist.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ClientErrorReport {
    /// Lowercase W3C trace id, present only when the client sent a valid one.
    pub trace_id: Option<String>,
    /// Allowlisted default attributes as `(key, value)`, in allowlist order.
    pub attributes: Vec<(&'static str, String)>,
    /// Allowlisted debug attributes, empty unless the relay accepts debug payloads.
    pub debug_attributes: Vec<(&'static str, String)>,
}

impl ClientErrorReport {
    /// The value of an allowlisted default attribute.
    #[must_use]
    pub fn attribute(&self, key: &str) -> Option<&str> {
        find(&self.attributes, key)
    }

    /// The value of an allowlisted debug attribute.
    #[must_use]
    pub fn debug_attribute(&self, key: &str) -> Option<&str> {
        find(&self.debug_attributes, key)
    }
}

fn find<'a>(attributes: &'a [(&'static str, String)], key: &str) -> Option<&'a str> {
    attributes
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, value)| value.as_str())
}

/// Reports kept from one request and the number of records dropped over the record cap.
#[derive(Debug, Default)]
pub(super) struct FilteredBatch {
    pub(super) reports: Vec<ClientErrorReport>,
    pub(super) rejected: usize,
}

pub(super) fn filter(
    request: LogsRequest,
    max_records: usize,
    accept_debug: bool,
) -> FilteredBatch {
    let mut batch = FilteredBatch::default();
    let records = request
        .resource_logs
        .into_iter()
        .flat_map(|resource| resource.scope_logs)
        .flat_map(|scope| scope.log_records);
    for record in records {
        if batch.reports.len() >= max_records {
            batch.rejected = batch.rejected.saturating_add(1);
            continue;
        }
        batch.reports.push(report(record, accept_debug));
    }
    batch
}

fn report(record: LogRecord, accept_debug: bool) -> ClientErrorReport {
    let debug_keys: &[&'static str] = if accept_debug {
        &DEBUG_ATTRIBUTE_KEYS
    } else {
        &[]
    };
    ClientErrorReport {
        trace_id: record.trace_id.and_then(valid_trace_id),
        attributes: allowed(&record.attributes, &DEFAULT_ATTRIBUTE_KEYS, DEFAULT_VALUES),
        debug_attributes: allowed(&record.attributes, debug_keys, DEBUG_VALUES),
    }
}

fn allowed(
    attributes: &[KeyValue],
    keys: &[&'static str],
    rule: ValueRule,
) -> Vec<(&'static str, String)> {
    keys.iter()
        .filter_map(|key| {
            attributes
                .iter()
                .find(|attribute| attribute.key == *key)
                .and_then(|attribute| attribute.value.string_value.as_deref())
                .filter(|value| acceptable(value, rule))
                .map(|value| (*key, value.to_owned()))
        })
        .collect()
}

fn acceptable(value: &str, rule: ValueRule) -> bool {
    !value.is_empty()
        && value.chars().count() <= rule.max_chars
        && !value
            .chars()
            .any(|character| character.is_control() && !(rule.multiline && character == '\n'))
}

fn valid_trace_id(value: String) -> Option<String> {
    let valid = value.len() == TRACE_ID_HEX_LEN
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        && value.bytes().any(|byte| byte != b'0');
    valid.then_some(value)
}
