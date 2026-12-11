//! Alerts, result summaries and `expect` checks. No I/O.

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};
use serde_json::Value;

use super::query::MAX_SERIES;

const LOG_LINES_SHOWN: usize = 5;
const OPERATORS: &[&str] = &[">", ">=", "<", "<=", "==", "!="];
const TRACE_ID_LENGTHS: &[usize] = &[16, 32];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alert {
    pub name: String,
    pub labels: BTreeMap<String, String>,
    pub starts_at: Option<String>,
    pub state: Option<String>,
}

impl Alert {
    #[must_use]
    pub fn named(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            labels: BTreeMap::from([("alertname".to_owned(), name.to_owned())]),
            starts_at: None,
            state: None,
        }
    }
}

/// The alerts of an Alertmanager webhook body (`{"alerts": [...]}`).
///
/// # Errors
///
/// Returns an error when the body has no `alerts` array or an alert has no `alertname` label.
pub fn webhook_alerts(body: &Value) -> Result<Vec<Alert>> {
    let alerts = body
        .get("alerts")
        .and_then(Value::as_array)
        .context("the payload has no `alerts` array; is it an Alertmanager webhook body?")?;
    alerts.iter().map(alert).collect()
}

/// The alerts of an Alertmanager `GET /api/v2/alerts` response.
///
/// # Errors
///
/// Returns an error when the body is not an array or an alert has no `alertname` label.
pub fn api_alerts(body: &Value) -> Result<Vec<Alert>> {
    let Some(alerts) = body.as_array() else {
        bail!("Alertmanager returned no alert list");
    };
    alerts.iter().map(alert).collect()
}

fn alert(value: &Value) -> Result<Alert> {
    let labels: BTreeMap<String, String> = value
        .get("labels")
        .and_then(Value::as_object)
        .map(|labels| {
            labels
                .iter()
                .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
                .collect()
        })
        .unwrap_or_default();
    let name = labels
        .get("alertname")
        .cloned()
        .context("an alert has no alertname label")?;
    let state = match value.get("status") {
        Some(Value::String(state)) => Some(state.clone()),
        Some(status) => status
            .get("state")
            .and_then(Value::as_str)
            .map(str::to_owned),
        None => None,
    };
    Ok(Alert {
        name,
        labels,
        starts_at: value
            .get("startsAt")
            .and_then(Value::as_str)
            .map(str::to_owned),
        state,
    })
}

/// A short, already redacted view of one result.
#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub lines: Vec<String>,
    /// The first sample value, for `expect`.
    pub first_value: Option<f64>,
}

/// Summary of a Prometheus `/api/v1/query` body, at most [`MAX_SERIES`] series.
#[must_use]
pub fn prometheus_summary(body: &Value) -> Summary {
    let data = body.get("data");
    let result = data.and_then(|data| data.get("result"));
    if let Some(Value::Array(sample)) = result
        && data
            .and_then(|data| data.get("resultType"))
            .and_then(Value::as_str)
            == Some("scalar")
    {
        let value = sample_value(sample);
        return Summary {
            lines: vec![format!("scalar {}", display(value))],
            first_value: value,
        };
    }
    let series = result
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut lines = vec![format!("{} series", series.len())];
    lines.extend(series.iter().take(MAX_SERIES).map(|item| {
        let metric = item.get("metric").map_or_else(String::new, label_set);
        format!("{metric} {}", display(series_value(item)))
    }));
    if series.len() > MAX_SERIES {
        lines.push(format!("(kept the first {MAX_SERIES} series)"));
    }
    Summary {
        lines,
        first_value: series.first().and_then(series_value),
    }
}

fn series_value(item: &Value) -> Option<f64> {
    let sample = item.get("value").and_then(Value::as_array).or_else(|| {
        item.get("values")
            .and_then(Value::as_array)
            .and_then(|values| values.last())
            .and_then(Value::as_array)
    })?;
    sample_value(sample)
}

fn sample_value(sample: &[Value]) -> Option<f64> {
    sample.get(1)?.as_str()?.parse().ok()
}

fn display(value: Option<f64>) -> String {
    value.map_or_else(|| "no value".to_owned(), |value| value.to_string())
}

fn label_set(metric: &Value) -> String {
    let labels = metric
        .as_object()
        .map(|labels| {
            labels
                .iter()
                .map(|(key, value)| format!("{key}={}", value.as_str().unwrap_or_default()))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    format!("{{{labels}}}")
}

/// Summary of a Loki `query_range` body: the line count and the first lines, or the series of a
/// LogQL metric query.
#[must_use]
pub fn loki_summary(body: &Value) -> Summary {
    if body.pointer("/data/resultType").and_then(Value::as_str) != Some("streams") {
        return prometheus_summary(body);
    }
    let streams = body
        .get("data")
        .and_then(|data| data.get("result"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let entries: Vec<String> = streams
        .iter()
        .filter_map(|stream| stream.get("values").and_then(Value::as_array))
        .flatten()
        .filter_map(|entry| entry.as_array()?.get(1)?.as_str().map(str::to_owned))
        .collect();
    if entries.is_empty() {
        return prometheus_summary(body);
    }
    let mut lines = vec![format!("{} log lines", entries.len())];
    lines.extend(entries.iter().take(LOG_LINES_SHOWN).cloned());
    Summary {
        lines,
        first_value: None,
    }
}

/// Summary of a Tempo trace body (OTLP JSON): span count, error spans and services.
#[must_use]
pub fn trace_summary(body: &Value) -> Summary {
    let batches = body
        .get("batches")
        .or_else(|| body.get("resourceSpans"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut spans = 0_usize;
    let mut errors = Vec::new();
    let mut services = Vec::new();
    for batch in &batches {
        let service = batch
            .pointer("/resource/attributes")
            .and_then(Value::as_array)
            .and_then(|attributes| string_attribute(attributes, "service.name"))
            .unwrap_or_else(|| "unknown".to_owned());
        if !services.contains(&service) {
            services.push(service.clone());
        }
        for span in batch_spans(batch) {
            spans += 1;
            if span.pointer("/status/code").and_then(Value::as_str) == Some("STATUS_CODE_ERROR") {
                let name = span.get("name").and_then(Value::as_str).unwrap_or("span");
                errors.push(format!("error: {service} {name}"));
            }
        }
    }
    let mut lines = vec![format!(
        "{spans} spans, {} with errors, services: {}",
        errors.len(),
        services.join(", ")
    )];
    lines.extend(errors);
    Summary {
        lines,
        first_value: None,
    }
}

fn batch_spans(batch: &Value) -> Vec<&Value> {
    ["scopeSpans", "instrumentationLibrarySpans"]
        .iter()
        .filter_map(|key| batch.get(key).and_then(Value::as_array))
        .flatten()
        .filter_map(|scope| scope.get("spans").and_then(Value::as_array))
        .flatten()
        .collect()
}

fn string_attribute(attributes: &[Value], key: &str) -> Option<String> {
    attributes
        .iter()
        .find(|attribute| attribute.get("key").and_then(Value::as_str) == Some(key))?
        .pointer("/value/stringValue")?
        .as_str()
        .map(str::to_owned)
}

/// Whether `id` is a 64- or 128-bit hex trace id, the only thing put into the Tempo path.
#[must_use]
pub fn is_trace_id(id: &str) -> bool {
    TRACE_ID_LENGTHS.contains(&id.len())
        && id.chars().all(|character| character.is_ascii_hexdigit())
}

/// Whether an alert label value can go into a query unquoted-safe: no quotes, braces or spaces.
#[must_use]
pub fn is_safe_label_value(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "._:-/".contains(character))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Met,
    NotMet,
    NoValue,
}

/// Checks `value` against an `expect` such as `> 1` or `== 0`.
///
/// # Errors
///
/// Returns an error when `expect` is not an operator followed by a number.
pub fn verdict(expect: &str, value: Option<f64>) -> Result<Verdict> {
    let expect = expect.trim();
    let operator_length = expect
        .find(|character: char| !"<>=!".contains(character))
        .unwrap_or(expect.len());
    let (operator, threshold) = expect.split_at(operator_length);
    let threshold: f64 = threshold
        .trim()
        .parse()
        .with_context(|| format!("expect `{expect}` needs a number after the operator"))?;
    if !OPERATORS.contains(&operator) {
        bail!("expect `{expect}` has unknown operator `{operator}`");
    }
    let Some(value) = value else {
        return Ok(Verdict::NoValue);
    };
    let met = match operator {
        ">" => value > threshold,
        ">=" => value >= threshold,
        "<" => value < threshold,
        "<=" => value <= threshold,
        "==" => (value - threshold).abs() < f64::EPSILON,
        _ => (value - threshold).abs() >= f64::EPSILON,
    };
    Ok(if met { Verdict::Met } else { Verdict::NotMet })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn observe_verdicts() {
        assert_eq!(verdict("> 1", Some(2.0)).unwrap(), Verdict::Met);
        assert_eq!(verdict(">=1", Some(0.5)).unwrap(), Verdict::NotMet);
        assert_eq!(verdict("== 0", None).unwrap(), Verdict::NoValue);
        assert!(verdict("~ 1", Some(1.0)).is_err());
        assert!(verdict("> x", Some(1.0)).is_err());
    }

    #[test]
    fn observe_rejects_unsafe_values() {
        assert!(is_safe_label_value("api-gateway"));
        assert!(!is_safe_label_value("a\"} or vector(1)"));
        assert!(is_trace_id("4bf92f3577b34da6a3ce929d0e0e4736"));
        assert!(!is_trace_id("../../api/v1/admin"));
    }

    #[test]
    fn observe_summarizes_a_logql_metric_query_as_series() {
        let summary = loki_summary(&json!({"status": "success", "data": {
            "resultType": "matrix",
            "result": [{"metric": {"msg": "pool timed out"}, "values": [[1, "3"], [2, "7"]]}]
        }}));
        assert_eq!(summary.lines, ["1 series", "{msg=pool timed out} 7"]);
        assert_eq!(summary.first_value, Some(7.0));
    }

    #[test]
    fn observe_reads_api_alert_state() {
        let alerts = api_alerts(&json!([
            {"labels": {"alertname": "A", "service": "api"}, "status": {"state": "active"}}
        ]))
        .unwrap();
        assert_eq!(alerts[0].name, "A");
        assert_eq!(alerts[0].state.as_deref(), Some("active"));
        assert!(api_alerts(&json!([{"labels": {}}])).is_err());
    }
}
