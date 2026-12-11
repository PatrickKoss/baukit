use std::{
    collections::BTreeMap,
    fs,
    future::Future,
    path::{Path, PathBuf},
    sync::Mutex,
};

use anyhow::Result;
use serde_json::Value;

use super::{
    ObserveSubcommand, append_evidence, domain, execute, load_runbooks,
    port::{LokiQuery, PrometheusQuery, QueryPort},
    query::MAX_LOG_LINES,
    redact::Redactor,
    service::{Observer, Outcome},
};

const NOW: u64 = 1_765_353_600;
const PLANTED: &[&str] = &[
    "@example.",
    "eyJhbGci",
    "abc123",
    "sk_live",
    "u-1001",
    "u-42",
    "o-77",
    "Bearer abc",
];

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/observe")
}

fn fixture(name: &str) -> Value {
    let text = fs::read_to_string(fixtures().join(name)).unwrap();
    serde_json::from_str(&text).unwrap()
}

/// Recorded responses, and the requests the service sent.
#[derive(Default)]
struct RecordedQuery {
    prometheus: Mutex<Vec<PrometheusQuery>>,
    loki: Mutex<Vec<LokiQuery>>,
}

impl QueryPort for RecordedQuery {
    fn alerts(&self) -> impl Future<Output = Result<Value>> + Send {
        std::future::ready(Ok(fixture("alertmanager-alerts.json")))
    }

    fn prometheus(&self, query: &PrometheusQuery) -> impl Future<Output = Result<Value>> + Send {
        self.prometheus.lock().unwrap().push(query.clone());
        std::future::ready(Ok(fixture("prometheus-vector.json")))
    }

    fn loki(&self, query: &LokiQuery) -> impl Future<Output = Result<Value>> + Send {
        self.loki.lock().unwrap().push(query.clone());
        std::future::ready(Ok(fixture("loki-streams.json")))
    }

    fn trace(&self, _id: &str) -> impl Future<Output = Result<Value>> + Send {
        std::future::ready(Ok(fixture("tempo-trace.json")))
    }
}

fn observer(port: &RecordedQuery) -> Observer<'_, RecordedQuery> {
    Observer {
        port,
        redactor: Redactor::new().unwrap(),
        runbooks: load_runbooks(&[fixtures().join("runbooks")]).unwrap(),
        now: NOW,
        raw: false,
        window: "15m".to_owned(),
    }
}

fn assert_no_planted_data(outcome: &Outcome) {
    let printed = outcome.lines.join("\n");
    let evidence: Vec<String> = outcome.evidence.iter().map(Value::to_string).collect();
    for text in [printed, evidence.join("\n")] {
        for planted in PLANTED {
            assert!(!text.contains(planted), "`{planted}` survived in:\n{text}");
        }
    }
}

#[test]
fn observe_triage_from_payload_runs_tagged_blocks_redacted() {
    let port = RecordedQuery::default();
    let payload = fixture("alertmanager-webhook.json");
    let alerts = domain::webhook_alerts(&payload).unwrap();
    let outcome = observer(&port).triage(&alerts).unwrap();

    let prometheus = port.prometheus.lock().unwrap();
    assert_eq!(
        prometheus.as_slice(),
        [PrometheusQuery {
            query:
                "sum by (to) (increase(egress_circuit_transitions_total{service=\"orders-api\", \
                    environment=\"testing\"}[15m]))"
                    .to_owned(),
            time: NOW,
        }]
    );
    let loki = port.loki.lock().unwrap();
    assert_eq!(loki.len(), 1);
    assert_eq!(loki[0].start, NOW - 900);
    assert_eq!(loki[0].limit, MAX_LOG_LINES);

    let printed = outcome.lines.join("\n");
    assert!(printed.contains("expect > 1: met"), "{printed}");
    assert!(printed.contains("outbox-depth: skipped, `sql` blocks are not run"));
    assert!(printed.contains("4 log lines"));
    assert!(printed.contains("[email]"));
    assert_eq!(outcome.evidence.len(), 2);
    assert_no_planted_data(&outcome);
}

#[test]
fn observe_triage_by_name_and_payload_run_the_same_blocks() {
    let by_name = RecordedQuery::default();
    let mut alert = domain::Alert::named("BaukitEgressCircuitOpen");
    alert
        .labels
        .insert("service".to_owned(), "orders-api".to_owned());
    alert
        .labels
        .insert("environment".to_owned(), "testing".to_owned());
    observer(&by_name).triage(&[alert]).unwrap();

    let by_payload = RecordedQuery::default();
    let alerts = domain::webhook_alerts(&fixture("alertmanager-webhook.json")).unwrap();
    observer(&by_payload).triage(&alerts).unwrap();

    assert_eq!(
        *by_name.prometheus.lock().unwrap(),
        *by_payload.prometheus.lock().unwrap()
    );
    assert_eq!(
        *by_name.loki.lock().unwrap(),
        *by_payload.loki.lock().unwrap()
    );
}

#[test]
fn observe_triage_skips_blocks_without_values_and_unsafe_labels() {
    let port = RecordedQuery::default();
    let mut alert = domain::Alert::named("BaukitEgressCircuitOpen");
    alert
        .labels
        .insert("service".to_owned(), "x\"} or vector(1) #".to_owned());
    let outcome = observer(&port).triage(&[alert]).unwrap();
    let printed = outcome.lines.join("\n");
    assert!(printed.contains("ignored label service"), "{printed}");
    assert!(printed.contains("circuit-transitions: skipped, no value for <service>"));
    assert!(port.prometheus.lock().unwrap().is_empty());
    assert!(port.loki.lock().unwrap().is_empty());
}

#[test]
fn observe_alerts_trace_and_template_are_redacted() {
    let port = RecordedQuery::default();
    let observer = observer(&port);
    let alerts = observer.alerts().unwrap();
    assert!(alerts.lines[0].starts_with("2 active alerts"));
    assert_no_planted_data(&alerts);

    let trace = observer.trace("4bf92f3577b34da6a3ce929d0e0e4736").unwrap();
    assert_eq!(
        trace.lines,
        [
            "2 spans, 1 with errors, services: orders-api",
            "error: orders-api POST /orders"
        ]
    );
    assert_no_planted_data(&trace);
    assert!(observer.trace("../admin").is_err());

    let values = BTreeMap::from([("service".to_owned(), "orders-api".to_owned())]);
    let logs = observer.template("egress-errors", &values).unwrap();
    assert!(logs.lines[0].contains("skipped, no value for <environment>"));
    let values = BTreeMap::from([
        ("service".to_owned(), "orders-api".to_owned()),
        ("environment".to_owned(), "testing".to_owned()),
    ]);
    let logs = observer.template("egress-errors", &values).unwrap();
    assert_no_planted_data(&logs);
    assert!(observer.template("missing", &values).is_err());
}

#[test]
fn observe_window_over_the_cap_runs_nothing() {
    let port = RecordedQuery::default();
    let mut observer = observer(&port);
    observer.window = "30d".to_owned();
    let alerts = domain::webhook_alerts(&fixture("alertmanager-webhook.json")).unwrap();
    let outcome = observer.triage(&alerts).unwrap();
    assert!(
        outcome
            .lines
            .join("\n")
            .contains("is not a duration up to 24h")
    );
    assert!(port.prometheus.lock().unwrap().is_empty());
    assert!(port.loki.lock().unwrap().is_empty());
}

#[test]
fn observe_runbook_and_evidence_log() {
    let port = RecordedQuery::default();
    let observer = observer(&port);
    let runbook = execute(
        &observer,
        &ObserveSubcommand::Runbook {
            alert: "BaukitEgressCircuitOpen".to_owned(),
        },
    )
    .unwrap();
    assert!(runbook.lines[0].ends_with("egress-circuit-open.md"));
    assert!(runbook.lines.contains(&"## First checks".to_owned()));

    let alerts = domain::webhook_alerts(&fixture("alertmanager-webhook.json")).unwrap();
    let outcome = observer.triage(&alerts).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("logs/evidence.ndjson");
    append_evidence(&log, &outcome.evidence).unwrap();
    append_evidence(&log, &outcome.evidence).unwrap();
    let text = fs::read_to_string(&log).unwrap();
    let records: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(records.len(), 4);
    let first = &records[0];
    assert_eq!(first["source"], "prometheus");
    assert_eq!(first["block"], "circuit-transitions");
    assert_eq!(first["alert"], "BaukitEgressCircuitOpen");
    assert_eq!(first["result_sha256"].as_str().unwrap().len(), 64);
    assert_eq!(records[1]["start"], NOW - 900);
    assert!(!text.contains("@example."));
}
