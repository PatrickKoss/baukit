//! `baukit observe`: read-only, redacted queries against Alertmanager, Prometheus, Loki and Tempo,
//! driven by the `triage` blocks of the runbooks, with an NDJSON evidence log.

mod curl;
mod domain;
mod port;
pub(crate) mod query;
mod redact;
pub mod runbook;
mod service;
#[cfg(test)]
mod tests;

use std::{
    env, fs,
    future::Future,
    io::{IsTerminal, Read, Write},
    path::{Path, PathBuf},
    pin::pin,
    sync::Arc,
    task::{Context, Poll, Wake},
    thread::{self, Thread},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context as _, Result, bail};
use clap::{Args, Subcommand};
use serde_json::Value;

pub use curl::{CurlQuery, Endpoints};
pub use port::{LokiQuery, PrometheusQuery, QueryPort};
use redact::Redactor;
use service::{Observer, Outcome, RunbookFile};

const STDIN_PATH: &str = "-";

#[derive(Debug, Args)]
pub struct ObserveCommand {
    #[command(subcommand)]
    pub command: ObserveSubcommand,
    /// Runbook directory; repeatable. Default: docs/runbooks.
    #[arg(long, global = true)]
    pub runbooks: Vec<PathBuf>,
    /// NDJSON file each query appends its evidence record to.
    #[arg(long, global = true, default_value = ".observe/evidence.ndjson")]
    pub evidence: PathBuf,
    /// Window that fills `<window>` and bounds log queries, at most 24h.
    #[arg(long, global = true, default_value = query::DEFAULT_WINDOW)]
    pub window: String,
    /// Print results unredacted. Only on an interactive terminal; the evidence log stays redacted.
    #[arg(long, global = true)]
    pub raw: bool,
    /// Base URL of Alertmanager. Default: $BAUKIT_ALERTMANAGER_URL, else http://127.0.0.1:9093.
    #[arg(long, global = true)]
    pub alertmanager_url: Option<String>,
    /// Base URL of Prometheus. Default: $BAUKIT_PROMETHEUS_URL, else http://127.0.0.1:9090.
    #[arg(long, global = true)]
    pub prometheus_url: Option<String>,
    /// Base URL of Loki. Default: $BAUKIT_LOKI_URL, else http://127.0.0.1:3100.
    #[arg(long, global = true)]
    pub loki_url: Option<String>,
    /// Base URL of Tempo. Default: $BAUKIT_TEMPO_URL, else http://127.0.0.1:3200.
    #[arg(long, global = true)]
    pub tempo_url: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum ObserveSubcommand {
    /// List the active alerts in Alertmanager.
    Alerts,
    /// Run one runbook triage block, by its id.
    Query {
        #[arg(long)]
        template: String,
        /// Placeholder value as name=value, such as service=api; repeatable.
        #[arg(long = "set", value_parser = parse_assignment)]
        values: Vec<(String, String)>,
    },
    /// Print the runbook of an alert.
    Runbook { alert: String },
    /// Summarize a trace from Tempo.
    Trace { id: String },
    /// Run every triage block of the runbook of an alert, by name or from a webhook payload.
    Triage {
        /// Alert name, such as BaukitEgressCircuitOpen.
        #[arg(long, conflicts_with = "payload", required_unless_present = "payload")]
        alert: Option<String>,
        /// Alertmanager webhook body, a file or `-` for stdin.
        #[arg(long)]
        payload: Option<PathBuf>,
    },
}

fn parse_assignment(text: &str) -> Result<(String, String), String> {
    text.split_once('=')
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .ok_or_else(|| format!("`{text}` is not name=value"))
}

/// Runs one `baukit observe` subcommand against the services over curl.
///
/// # Errors
///
/// Returns an error for `--raw` off a terminal, unreadable runbooks or payloads, an unreachable
/// service, or an evidence log that cannot be written.
pub fn run(command: &ObserveCommand) -> Result<Vec<String>> {
    if command.raw && !std::io::stdout().is_terminal() {
        bail!("--raw is only for a person at a terminal; agents and pipes get redacted output");
    }
    let port = CurlQuery {
        endpoints: endpoints(command),
    };
    let observer = Observer {
        port: &port,
        redactor: Redactor::new()?,
        runbooks: load_runbooks(&runbook_dirs(command))?,
        now: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .context("system clock is before 1970")?
            .as_secs(),
        raw: command.raw,
        window: command.window.clone(),
    };
    let outcome = execute(&observer, &command.command)?;
    append_evidence(&command.evidence, &outcome.evidence)?;
    Ok(outcome.lines)
}

fn execute<Q: QueryPort>(
    observer: &Observer<'_, Q>,
    command: &ObserveSubcommand,
) -> Result<Outcome> {
    match command {
        ObserveSubcommand::Alerts => observer.alerts(),
        ObserveSubcommand::Query { template, values } => {
            observer.template(template, &values.iter().cloned().collect())
        }
        ObserveSubcommand::Runbook { alert } => observer.runbook(alert),
        ObserveSubcommand::Trace { id } => observer.trace(id),
        ObserveSubcommand::Triage { alert, payload } => {
            let alerts = match (alert, payload) {
                (Some(name), _) => vec![domain::Alert::named(name)],
                (None, Some(path)) => {
                    let body = observer.redactor.value(&read_payload(path)?);
                    domain::webhook_alerts(&body)?
                }
                (None, None) => bail!("pass --alert or --payload"),
            };
            observer.triage(&alerts)
        }
    }
}

fn endpoints(command: &ObserveCommand) -> Endpoints {
    let pick = |flag: &Option<String>, variable: &str, default: &str| {
        flag.clone()
            .or_else(|| env::var(variable).ok())
            .unwrap_or_else(|| default.to_owned())
    };
    Endpoints {
        alertmanager: pick(
            &command.alertmanager_url,
            "BAUKIT_ALERTMANAGER_URL",
            "http://127.0.0.1:9093",
        ),
        prometheus: pick(
            &command.prometheus_url,
            "BAUKIT_PROMETHEUS_URL",
            "http://127.0.0.1:9090",
        ),
        loki: pick(
            &command.loki_url,
            "BAUKIT_LOKI_URL",
            "http://127.0.0.1:3100",
        ),
        tempo: pick(
            &command.tempo_url,
            "BAUKIT_TEMPO_URL",
            "http://127.0.0.1:3200",
        ),
    }
}

fn runbook_dirs(command: &ObserveCommand) -> Vec<PathBuf> {
    if command.runbooks.is_empty() {
        vec![PathBuf::from("docs/runbooks")]
    } else {
        command.runbooks.clone()
    }
}

/// Every `*.md` file under `dirs`, sorted by path.
///
/// # Errors
///
/// Returns an error when a directory or file cannot be read.
pub fn load_runbooks(dirs: &[PathBuf]) -> Result<Vec<RunbookFile>> {
    let mut files = Vec::new();
    for dir in dirs {
        collect_markdown(dir, &mut files)?;
    }
    files.sort();
    files
        .into_iter()
        .map(|path| {
            let text = fs::read_to_string(&path)
                .with_context(|| format!("could not read {}", path.display()))?;
            Ok(RunbookFile {
                path: path.to_string_lossy().into_owned(),
                runbook: runbook::Runbook::parse(&text),
                text,
            })
        })
        .collect()
}

fn collect_markdown(dir: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    let entries = fs::read_dir(dir)
        .with_context(|| format!("could not read runbooks in {}", dir.display()))?;
    for entry in entries {
        let path = entry?.path();
        if path.is_dir() {
            collect_markdown(&path, files)?;
        } else if path.extension().is_some_and(|extension| extension == "md") {
            files.push(path);
        }
    }
    Ok(())
}

fn read_payload(path: &Path) -> Result<Value> {
    let text = if path == Path::new(STDIN_PATH) {
        let mut text = String::new();
        std::io::stdin().read_to_string(&mut text)?;
        text
    } else {
        fs::read_to_string(path).with_context(|| format!("could not read {}", path.display()))?
    };
    serde_json::from_str(&text).context("the payload is not JSON")
}

fn append_evidence(path: &Path, records: &[Value]) -> Result<()> {
    if records.is_empty() {
        return Ok(());
    }
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("could not open {}", path.display()))?;
    for record in records {
        writeln!(file, "{record}")?;
    }
    Ok(())
}

/// Why `expect` is not an operator and a number, such as `> 1`.
pub(crate) fn expect_problem(expect: &str) -> Result<(), String> {
    domain::verdict(expect, None)
        .map(drop)
        .map_err(|error| error.to_string())
}

struct ThreadWaker(Thread);

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Drives a port future to completion on the current thread.
fn block_on<T>(future: impl Future<Output = T>) -> T {
    let waker = Arc::new(ThreadWaker(thread::current())).into();
    let mut context = Context::from_waker(&waker);
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
        thread::park();
    }
}
