//! [`QueryPort`] over `curl`, the CLI's one outbound HTTP path (see `models::tlc::CurlFetch`). The
//! CLI has no async runtime or HTTP client crate, so each future runs curl and is ready at once.

use std::{future::Future, process::Command};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use super::port::{LokiQuery, PrometheusQuery, QueryPort};

const TIMEOUT_SECONDS: &str = "30";

/// Base URLs of the four services, such as `http://127.0.0.1:9090` after a port-forward.
#[derive(Debug, Clone)]
pub struct Endpoints {
    pub alertmanager: String,
    pub prometheus: String,
    pub loki: String,
    pub tempo: String,
}

pub struct CurlQuery {
    pub endpoints: Endpoints,
}

impl QueryPort for CurlQuery {
    fn alerts(&self) -> impl Future<Output = Result<Value>> + Send {
        std::future::ready(get(
            &self.endpoints.alertmanager,
            "/api/v2/alerts",
            &[("active", "true".to_owned())],
        ))
    }

    fn prometheus(&self, query: &PrometheusQuery) -> impl Future<Output = Result<Value>> + Send {
        std::future::ready(get(
            &self.endpoints.prometheus,
            "/api/v1/query",
            &[
                ("query", query.query.clone()),
                ("time", query.time.to_string()),
            ],
        ))
    }

    fn loki(&self, query: &LokiQuery) -> impl Future<Output = Result<Value>> + Send {
        std::future::ready(get(
            &self.endpoints.loki,
            "/loki/api/v1/query_range",
            &[
                ("query", query.query.clone()),
                ("start", query.start.to_string()),
                ("end", query.end.to_string()),
                ("limit", query.limit.to_string()),
            ],
        ))
    }

    fn trace(&self, id: &str) -> impl Future<Output = Result<Value>> + Send {
        std::future::ready(get(
            &self.endpoints.tempo,
            &format!("/api/traces/{id}"),
            &[],
        ))
    }
}

fn get(base: &str, path: &str, parameters: &[(&str, String)]) -> Result<Value> {
    let url = format!("{}{path}", base.trim_end_matches('/'));
    let mut command = Command::new("curl");
    command.args([
        "--fail",
        "--silent",
        "--show-error",
        "--max-time",
        TIMEOUT_SECONDS,
        "--get",
        "--header",
        "Accept: application/json",
    ]);
    for (name, value) in parameters {
        command
            .arg("--data-urlencode")
            .arg(format!("{name}={value}"));
    }
    let output = command.arg(&url).output().context("could not run curl")?;
    if !output.status.success() {
        bail!(
            "GET {url} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    serde_json::from_slice(&output.stdout).with_context(|| format!("GET {url} returned no JSON"))
}
