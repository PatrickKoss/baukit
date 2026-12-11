//! The `baukit observe` use cases over a [`QueryPort`]: list alerts, show a runbook, run one
//! triage block, fetch a trace, and run every triage block of an alert's runbook.

use std::{collections::BTreeMap, future::Future};

use anyhow::{Result, bail};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{
    block_on,
    domain::{
        Alert, Summary, Verdict, is_safe_label_value, is_trace_id, loki_summary,
        prometheus_summary, trace_summary, verdict,
    },
    port::{LokiQuery, PrometheusQuery, QueryPort},
    query::{
        DEFAULT_WINDOW, Language, MAX_LOG_LINES, MAX_WINDOW_SECONDS, shape_problem, window_seconds,
    },
    redact::Redactor,
    runbook::{ALLOWED_PLACEHOLDERS, Block, Runbook, fill, placeholders},
};

/// A runbook file and its parsed form.
#[derive(Debug, Clone)]
pub struct RunbookFile {
    pub path: String,
    pub text: String,
    pub runbook: Runbook,
}

/// What a use case prints, and the evidence records it produced.
#[derive(Debug, Default)]
pub struct Outcome {
    pub lines: Vec<String>,
    pub evidence: Vec<Value>,
}

pub struct Observer<'a, Q> {
    pub port: &'a Q,
    pub redactor: Redactor,
    pub runbooks: Vec<RunbookFile>,
    /// Unix seconds every query ends at.
    pub now: u64,
    /// Print results unredacted. The evidence log is always redacted.
    pub raw: bool,
    pub window: String,
}

impl<Q: QueryPort> Observer<'_, Q> {
    /// # Errors
    ///
    /// Returns an error when Alertmanager cannot be reached or returns no alert list.
    pub fn alerts(&self) -> Result<Outcome> {
        let body = self.fetch("alertmanager", "/api/v2/alerts", None, self.port.alerts())?;
        let alerts = super::domain::api_alerts(&self.shown(&body.raw))?;
        let mut lines = vec![format!("{} active alerts", alerts.len())];
        lines.extend(alerts.iter().map(alert_line));
        Ok(Outcome {
            lines,
            evidence: vec![body.evidence],
        })
    }

    /// # Errors
    ///
    /// Returns an error when no runbook has `alert` as its title.
    pub fn runbook(&self, alert: &str) -> Result<Outcome> {
        let Some(file) = self.runbook_for(alert) else {
            bail!("no runbook has the title `# {alert}`");
        };
        let mut lines = vec![format!("runbook: {}", file.path)];
        lines.extend(file.text.lines().map(str::to_owned));
        Ok(Outcome {
            lines,
            evidence: Vec::new(),
        })
    }

    /// Runs the triage block `id` with placeholder `values`.
    ///
    /// # Errors
    ///
    /// Returns an error when no runbook has a triage block with that id.
    pub fn template(&self, id: &str, values: &BTreeMap<String, String>) -> Result<Outcome> {
        let Some(block) = self
            .runbooks
            .iter()
            .flat_map(|file| file.runbook.triage_blocks())
            .find(|block| block.id() == Some(id))
        else {
            bail!("no runbook has a triage block with id={id}");
        };
        let mut outcome = Outcome::default();
        self.run_block(block, values, None, &mut outcome)?;
        Ok(outcome)
    }

    /// # Errors
    ///
    /// Returns an error for an id that is not a hex trace id, or when Tempo cannot be reached.
    pub fn trace(&self, id: &str) -> Result<Outcome> {
        if !is_trace_id(id) {
            bail!("`{id}` is not a 16- or 32-character hex trace id");
        }
        let body = self.fetch("tempo", id, None, self.port.trace(id))?;
        Ok(Outcome {
            lines: trace_summary(&self.shown(&body.raw)).lines,
            evidence: vec![body.evidence],
        })
    }

    /// Runs every triage block of each alert's runbook, filled from the alert's labels.
    ///
    /// # Errors
    ///
    /// Returns an error when a query service cannot be reached.
    pub fn triage(&self, alerts: &[Alert]) -> Result<Outcome> {
        let mut outcome = Outcome::default();
        for alert in alerts {
            outcome.lines.push(alert_line(alert));
            let Some(file) = self.runbook_for(&alert.name) else {
                outcome
                    .lines
                    .push(format!("  no runbook has the title `# {}`", alert.name));
                continue;
            };
            outcome.lines.push(format!("  runbook: {}", file.path));
            let values = self.alert_values(alert, &mut outcome.lines);
            let blocks: Vec<&Block> = file.runbook.triage_blocks().collect();
            if blocks.is_empty() {
                outcome
                    .lines
                    .push("  the runbook has no triage blocks".to_owned());
            }
            for block in blocks {
                self.run_block(block, &values, Some(&alert.name), &mut outcome)?;
            }
        }
        Ok(outcome)
    }

    fn alert_values(&self, alert: &Alert, lines: &mut Vec<String>) -> BTreeMap<String, String> {
        let mut values = BTreeMap::from([("window".to_owned(), self.window.clone())]);
        for name in ALLOWED_PLACEHOLDERS {
            let Some(value) = alert.labels.get(*name) else {
                continue;
            };
            if is_safe_label_value(value) {
                values.insert((*name).to_owned(), value.clone());
            } else {
                lines.push(format!(
                    "  ignored label {name}: its value is not a plain identifier"
                ));
            }
        }
        values
    }

    fn runbook_for(&self, alert: &str) -> Option<&RunbookFile> {
        self.runbooks
            .iter()
            .find(|file| file.runbook.title.as_deref() == Some(alert))
    }

    fn run_block(
        &self,
        block: &Block,
        values: &BTreeMap<String, String>,
        alert: Option<&str>,
        outcome: &mut Outcome,
    ) -> Result<()> {
        let id = block.id().unwrap_or("untitled");
        let Some(language) = Language::from_fence(&block.language) else {
            outcome.lines.push(format!(
                "  {id}: skipped, `{}` blocks are not run",
                block.language
            ));
            return Ok(());
        };
        let query = fill(block.body.trim(), values);
        if let Some(skip) = skip_reason(language, &query, values) {
            outcome.lines.push(format!("  {id}: skipped, {skip}"));
            return Ok(());
        }
        let (summary, mut evidence) = self.run_query(language, &query)?;
        if let Value::Object(record) = &mut evidence {
            record.insert("block".to_owned(), json!(id));
            if let Some(alert) = alert {
                record.insert("alert".to_owned(), json!(alert));
            }
        }
        outcome.lines.push(format!("  {id}: {query}"));
        outcome
            .lines
            .extend(summary.lines.iter().map(|line| format!("    {line}")));
        if let Some(expect) = block.expect() {
            let shown = match verdict(expect, summary.first_value)? {
                Verdict::Met => "met",
                Verdict::NotMet => "not met",
                Verdict::NoValue => "no value to compare",
            };
            outcome.lines.push(format!("    expect {expect}: {shown}"));
        }
        outcome.evidence.push(evidence);
        Ok(())
    }

    fn run_query(&self, language: Language, query: &str) -> Result<(Summary, Value)> {
        match language {
            Language::PromQl => {
                let request = PrometheusQuery {
                    query: query.to_owned(),
                    time: self.now,
                };
                let body = self.fetch("prometheus", query, None, self.port.prometheus(&request))?;
                Ok((prometheus_summary(&self.shown(&body.raw)), body.evidence))
            }
            Language::LogQl => {
                let span = window_seconds(&self.window).unwrap_or(MAX_WINDOW_SECONDS);
                let request = LokiQuery {
                    query: query.to_owned(),
                    start: self.now.saturating_sub(span),
                    end: self.now,
                    limit: MAX_LOG_LINES,
                };
                let range = Some((request.start, request.end));
                let body = self.fetch("loki", query, range, self.port.loki(&request))?;
                Ok((loki_summary(&self.shown(&body.raw)), body.evidence))
            }
        }
    }

    fn fetch(
        &self,
        source: &str,
        query: &str,
        range: Option<(u64, u64)>,
        response: impl Future<Output = Result<Value>>,
    ) -> Result<Fetched> {
        let raw = block_on(response)?;
        let redacted = self.redactor.value(&raw);
        let summary = match source {
            "prometheus" => prometheus_summary(&redacted),
            "loki" => loki_summary(&redacted),
            "tempo" => trace_summary(&redacted),
            _ => Summary {
                lines: vec![format!("{} items", redacted.as_array().map_or(0, Vec::len))],
                first_value: None,
            },
        };
        let (start, end) = range.unwrap_or((self.now, self.now));
        let evidence = json!({
            "at": self.now,
            "source": source,
            "query": self.redactor.text(query),
            "start": start,
            "end": end,
            "result_sha256": sha256(&redacted),
            "result": summary.lines.iter().take(3).collect::<Vec<_>>(),
        });
        Ok(Fetched { raw, evidence })
    }

    fn shown(&self, raw: &Value) -> Value {
        if self.raw {
            raw.clone()
        } else {
            self.redactor.value(raw)
        }
    }
}

struct Fetched {
    raw: Value,
    evidence: Value,
}

fn skip_reason(
    language: Language,
    query: &str,
    values: &BTreeMap<String, String>,
) -> Option<String> {
    if let Some(missing) = placeholders(query).first() {
        return Some(format!("no value for <{missing}>"));
    }
    let window = values.get("window").map_or(DEFAULT_WINDOW, String::as_str);
    match window_seconds(window) {
        Some(seconds) if seconds <= MAX_WINDOW_SECONDS => {}
        _ => return Some(format!("window `{window}` is not a duration up to 24h")),
    }
    shape_problem(language, query)
}

fn alert_line(alert: &Alert) -> String {
    let labels = ["severity", "service", "environment", "namespace"]
        .iter()
        .filter_map(|name| Some(format!("{name}={}", alert.labels.get(*name)?)))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "{} [{}] {labels} since {}",
        alert.name,
        alert.state.as_deref().unwrap_or("firing"),
        alert.starts_at.as_deref().unwrap_or("unknown")
    )
}

fn sha256(value: &Value) -> String {
    let digest = Sha256::digest(value.to_string().as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}
