//! The read-only query port and the requests it accepts. Every method is a GET against a query or
//! listing endpoint; the port has no way to send a write.

use std::future::Future;

use anyhow::Result;
use serde_json::Value;

/// A PromQL instant query at `time` (unix seconds).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrometheusQuery {
    pub query: String,
    pub time: u64,
}

/// A LogQL range query over `[start, end]` (unix seconds), at most `limit` lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LokiQuery {
    pub query: String,
    pub start: u64,
    pub end: u64,
    pub limit: u32,
}

/// Read access to Alertmanager, Prometheus, Loki and Tempo. Results are the raw JSON bodies.
pub trait QueryPort {
    /// `GET /api/v2/alerts` on Alertmanager.
    fn alerts(&self) -> impl Future<Output = Result<Value>> + Send;
    /// `GET /api/v1/query` on Prometheus.
    fn prometheus(&self, query: &PrometheusQuery) -> impl Future<Output = Result<Value>> + Send;
    /// `GET /loki/api/v1/query_range` on Loki.
    fn loki(&self, query: &LokiQuery) -> impl Future<Output = Result<Value>> + Send;
    /// `GET /api/traces/<id>` on Tempo.
    fn trace(&self, id: &str) -> impl Future<Output = Result<Value>> + Send;
}
