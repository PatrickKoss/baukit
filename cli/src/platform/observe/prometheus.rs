use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    path::Path,
};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

use crate::policy::{Tools, stdout_of};

const SERVICE: &str = "/api/v1/namespaces/observability/services/kube-prometheus-stack-prometheus:9090/proxy/api/v1/query";
const REQUEST_TIMEOUT: &str = "--request-timeout=60s";

const NAMESPACES: &str = "group by (namespace) (kube_namespace_labels)";
const CALLS: &str = "group by (namespace, container, destination) \
                     (last_over_time(baukit:egress_edge_last_seen:timestamp_seconds[15m]))";
const WEBHOOKS: &str = "group by (namespace, container, sender) \
                        (last_over_time(baukit:webhook_edge_last_seen:timestamp_seconds[15m]))";
const COUNTED_CALLS: &str = "group by (namespace) (egress_requests_total > 0 \
                             or webhook_requests_total{outcome=\"success\"} > 0)";
const HOSTS: &str = "group by (namespace, destination, server_address) \
                     (last_over_time(egress_destination_info[1d]))";
const PROVEN: &str = "group by (client, server) \
                      (last_over_time(baukit:service_graph_edge_last_seen:timestamp_seconds[15m]))";
const REPORTED: &str = "group by (client, server) (last_over_time(\
                        traces_service_graph_request_total{connection_type=\"virtual_node\",client!=\"user\"}[1d]))";

type Labels = BTreeMap<String, String>;

pub trait Prometheus {
    /// The labels of every series in the answer.
    fn query(&self, promql: &str) -> Result<Vec<Labels>>;
}

/// The Prometheus of the platform, through the API server of the cluster.
pub struct ClusterPrometheus<'a, T> {
    pub kubeconfig: &'a Path,
    pub tools: &'a T,
}

#[derive(Deserialize)]
struct Answer {
    status: String,
    #[serde(default)]
    error: String,
    data: Option<Data>,
}

#[derive(Deserialize)]
struct Data {
    result: Vec<Series>,
}

#[derive(Deserialize)]
struct Series {
    metric: Labels,
}

impl<T: Tools> Prometheus for ClusterPrometheus<'_, T> {
    fn query(&self, promql: &str) -> Result<Vec<Labels>> {
        let arguments = [
            "--kubeconfig".to_owned(),
            self.kubeconfig.display().to_string(),
            REQUEST_TIMEOUT.to_owned(),
            "get".to_owned(),
            "--raw".to_owned(),
            format!("{SERVICE}?query={}", percent_encoded(promql)),
        ];
        let text = stdout_of(self.tools, "kubectl", &arguments)
            .context("asking Prometheus in the namespace observability")?;
        let answer: Answer =
            serde_json::from_str(&text).context("Prometheus gave no JSON answer")?;
        ensure!(
            answer.status == "success",
            "Prometheus refused `{promql}`: {}",
            answer.error
        );
        let data = answer
            .data
            .context("Prometheus gave an answer without data")?;
        Ok(data
            .result
            .into_iter()
            .map(|series| series.metric)
            .collect())
    }
}

fn percent_encoded(text: &str) -> String {
    let mut encoded = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            // Writing to a String cannot fail.
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

/// A caller that counted a call through `baukit-egress`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Call {
    pub namespace: String,
    pub container: String,
    pub destination: String,
}

/// A webhook that an app accepted. Anyone can send one, and only the sender can sign it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Webhook {
    pub namespace: String,
    pub container: String,
    pub sender: String,
}

/// A call from the service graph. `client` is `<namespace>/<deployment>` from the Kubernetes API.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pair {
    pub client: String,
    pub server: String,
}

/// What Prometheus knows about the calls of the cluster, without counts and times.
#[derive(Debug, Default)]
pub struct Traffic {
    pub namespaces: BTreeSet<String>,
    pub calls: BTreeSet<Call>,
    pub webhooks: BTreeSet<Webhook>,
    /// The configured hosts by namespace and destination.
    pub hosts: BTreeMap<(String, String), BTreeSet<String>>,
    /// Both ends sent a span from their own address.
    pub proven: BTreeSet<Pair>,
    /// `server` is a host that the caller reported.
    pub reported: BTreeSet<Pair>,
}

impl Traffic {
    pub fn read(prometheus: &impl Prometheus) -> Result<Self> {
        let namespaces = prometheus.query(NAMESPACES)?;
        let calls = prometheus.query(CALLS)?;
        let webhooks = prometheus.query(WEBHOOKS)?;
        ensure!(
            !calls.is_empty()
                || !webhooks.is_empty()
                || prometheus.query(COUNTED_CALLS)?.is_empty(),
            "Prometheus counts calls and remembers none: install the recording rules in \
             baukit-edges.rules.yml of the chart baukit-observability, or wait for the next call when it is new"
        );
        let mut hosts: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
        for mut series in prometheus.query(HOSTS)? {
            let client = (
                taken(&mut series, "namespace"),
                taken(&mut series, "destination"),
            );
            hosts
                .entry(client)
                .or_default()
                .insert(taken(&mut series, "server_address"));
        }
        Ok(Self {
            namespaces: namespaces
                .into_iter()
                .map(|mut series| taken(&mut series, "namespace"))
                .collect(),
            calls: calls
                .into_iter()
                .map(|mut series| Call {
                    namespace: taken(&mut series, "namespace"),
                    container: taken(&mut series, "container"),
                    destination: taken(&mut series, "destination"),
                })
                .collect(),
            webhooks: webhooks
                .into_iter()
                .map(|mut series| Webhook {
                    namespace: taken(&mut series, "namespace"),
                    container: taken(&mut series, "container"),
                    sender: taken(&mut series, "sender"),
                })
                .collect(),
            hosts,
            proven: pairs(prometheus.query(PROVEN)?),
            reported: pairs(prometheus.query(REPORTED)?),
        })
    }
}

fn pairs(series: Vec<Labels>) -> BTreeSet<Pair> {
    series
        .into_iter()
        .map(|mut series| Pair {
            client: taken(&mut series, "client"),
            server: taken(&mut series, "server"),
        })
        .collect()
}

/// Prometheus leaves an empty label out.
fn taken(series: &mut Labels, label: &str) -> String {
    series.remove(label).unwrap_or_default()
}
