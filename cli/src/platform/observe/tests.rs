use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
};

use anyhow::bail;
use serde_json::{Value, json};
use tempfile::TempDir;

use super::*;
use crate::{
    platform::graph::{
        Answer, Direction, Edge, EdgeKind, Evidence, EvidenceType, ExternalCall, Node, NodeId,
    },
    policy::ToolOutput,
};

const DECLARED: &str = include_str!("../../../tests/fixtures/platform-map/edges/declared.json");
const KUBECONFIG: &str = "cluster.yaml";

const NAMESPACES: &str = "kube_namespace_labels";
const CALLS: &str = "egress_edge_last_seen";
const WEBHOOKS: &str = "webhook_edge_last_seen";
const COUNTED: &str = "egress_requests_total";
const HOSTS: &str = "egress_destination_info";
const PROVEN: &str = "service_graph_edge_last_seen";
const REPORTED: &str = "traces_service_graph_request_total";

/// A cluster whose Prometheus answers a query that names a metric with the series kept for it.
#[derive(Default)]
struct Cluster {
    series: BTreeMap<&'static str, Vec<Value>>,
    commands: RefCell<Vec<Vec<String>>>,
}

impl Cluster {
    fn with(mut self, metric: &'static str, series: impl IntoIterator<Item = Value>) -> Self {
        self.series.insert(metric, series.into_iter().collect());
        self
    }

    /// The namespaces of the map in `declared.json`.
    fn of_the_map() -> Self {
        Self::default().with(
            NAMESPACES,
            ["orders-testing", "billing-testing", "suite-hub-testing"]
                .map(|namespace| json!({"namespace": namespace})),
        )
    }
}

impl Tools for Cluster {
    fn run(&self, program: &str, args: &[String]) -> Result<ToolOutput> {
        assert_eq!(program, "kubectl");
        self.commands.borrow_mut().push(args.to_vec());
        let query = args.last().context("a query")?;
        let asked = [
            NAMESPACES, CALLS, WEBHOOKS, COUNTED, HOSTS, PROVEN, REPORTED,
        ]
        .into_iter()
        .find(|metric| query.contains(metric))
        .context("a query for a known metric")?;
        let result: Vec<Value> = self
            .series
            .get(asked)
            .into_iter()
            .flatten()
            .map(|labels| json!({"metric": labels, "value": [1_766_000_000.123, "1"]}))
            .collect();
        let answer = json!({
            "status": "success",
            "data": {"resultType": "vector", "result": result},
        });
        Ok(ToolOutput {
            success: true,
            stdout: answer.to_string(),
            stderr: String::new(),
        })
    }
}

struct Broken(&'static str, bool);

impl Tools for Broken {
    fn run(&self, _program: &str, _args: &[String]) -> Result<ToolOutput> {
        Ok(ToolOutput {
            success: self.1,
            stdout: self.0.to_owned(),
            stderr: self.0.to_owned(),
        })
    }
}

fn call(namespace: &str, container: &str, destination: &str) -> Value {
    json!({"namespace": namespace, "container": container, "destination": destination})
}

fn webhook(namespace: &str, container: &str, sender: &str) -> Value {
    json!({"namespace": namespace, "container": container, "sender": sender})
}

fn host(namespace: &str, destination: &str, host: &str) -> Value {
    json!({"namespace": namespace, "destination": destination, "server_address": host})
}

fn pair(client: &str, server: &str) -> Value {
    json!({"client": client, "server": server})
}

/// A checkout with a map and a kubeconfig.
fn checkout(map: &str) -> Result<(TempDir, ObserveRequest)> {
    let root = TempDir::new()?;
    fs::create_dir(root.path().join("docs"))?;
    fs::write(root.path().join(JSON_PATH), map)?;
    let kubeconfig = root.path().join(KUBECONFIG);
    fs::write(&kubeconfig, "")?;
    let request = ObserveRequest {
        root: root.path().to_owned(),
        kubeconfig,
        destinations_rule: None,
    };
    Ok((root, request))
}

/// The report lines and the text of `observed.json`.
fn observed(cluster: &impl Tools) -> Result<(Vec<String>, String)> {
    let (root, request) = checkout(DECLARED)?;
    let lines = observe(&request, cluster)?;
    Ok((lines, fs::read_to_string(root.path().join(OBSERVED_PATH))?))
}

fn error_of(cluster: &impl Tools) -> Result<String> {
    match observed(cluster) {
        Ok((lines, _)) => bail!("the command gave {lines:?}"),
        Err(error) => Ok(format!("{error:#}")),
    }
}

fn edge(text: &str, from: &str, to: &str) -> Result<Edge> {
    let (from, to): (NodeId, NodeId) = (from.parse()?, to.parse()?);
    let graph = Graph::from_json(text)?;
    let found = graph
        .edges()
        .find(|edge| edge.from == from && edge.to == to);
    found
        .cloned()
        .with_context(|| format!("an edge from {from} to {to} in {text}"))
}

fn proof(edge: &Edge) -> Vec<EvidenceType> {
    edge.evidence.iter().map(|evidence| evidence.kind).collect()
}

fn busy() -> Cluster {
    Cluster::of_the_map()
        .with(
            CALLS,
            [
                call("orders-testing", "worker", "mail"),
                call("billing-testing", "api", "rates"),
                call("billing-testing", "api", "oidc"),
                call("billing-testing", "worker", "feed"),
            ],
        )
        .with(
            HOSTS,
            [
                host("orders-testing", "mail", "api.mail.example"),
                host("billing-testing", "feed", "user-chosen"),
            ],
        )
        .with(
            PROVEN,
            [
                pair("orders-testing/orders-api", "billing-testing/billing-api"),
                pair("orders-testing/orders-worker", "orders-testing/orders-api"),
                pair("billing-testing/other", "orders-testing/orders-api"),
            ],
        )
        .with(
            REPORTED,
            [
                pair("billing-testing/billing-api", "invented.example"),
                pair("billing-testing/billing-api", "unknown"),
                pair("orders-testing/orders-worker", "api.mail.example"),
            ],
        )
}

#[test]
fn recorded_answers_give_the_calls_and_the_same_bytes_on_every_run() -> Result<()> {
    let (lines, text) = observed(&busy())?;
    assert_eq!(observed(&busy())?.1, text);
    insta::assert_snapshot!(text);
    assert_eq!(
        lines,
        [
            "declared and seen: 2",
            "declared, never seen: app/billing -> app/suite-hub",
            "declared, never seen: app/orders -> app/suite-hub",
            "seen, not declared: app/billing -> app/orders",
            "seen, not declared: app/billing -> external/host:invented.example",
            "seen, not declared: app/billing -> external/unknown:rates (rates)",
            "seen, not declared: app/billing -> external/unresolved-identity-provider (oidc)",
            "seen, not declared: app/billing -> external/user-chosen (feed)",
            "wrote observed.json",
        ]
    );
    Ok(())
}

#[test]
fn an_observed_call_joins_the_declared_one() -> Result<()> {
    let (_, text) = observed(&busy())?;
    let declared = Graph::from_json(DECLARED)?;
    let before = declared.edges().count();
    let merged = Graph::merge([declared, Graph::from_json(&text)?])?.to_json()?;
    let mail = edge(&merged, "app/orders", "external/example-mail")?;
    assert_eq!(
        proof(&mail),
        [
            EvidenceType::DataInventory,
            EvidenceType::Metric,
            EvidenceType::CallerReport
        ]
    );
    assert_eq!(Graph::from_json(&merged)?.edges().count(), before + 5);
    Ok(())
}

#[test]
fn a_callee_that_only_the_caller_names_is_no_proven_one() -> Result<()> {
    let cluster = Cluster::of_the_map()
        .with(
            PROVEN,
            [pair(
                "orders-testing/orders-api",
                "billing-testing/billing-api",
            )],
        )
        .with(
            REPORTED,
            [pair(
                "billing-testing/billing-api",
                "orders.orders-testing.svc",
            )],
        );
    let (_, text) = observed(&cluster)?;
    let proven = edge(&text, "app/orders", "app/billing")?;
    assert_eq!(proof(&proven), [EvidenceType::Trace]);
    let reported = edge(&text, "app/billing", "app/orders")?;
    assert_eq!(proof(&reported), [EvidenceType::CallerReport]);
    Ok(())
}

#[test]
fn a_workload_that_reports_many_hosts_is_named_and_its_hosts_are_not() -> Result<()> {
    let invented =
        (0..21).map(|number| pair("orders-testing/orders-api", &format!("h{number}.example")));
    let (_, text) = observed(&Cluster::of_the_map().with(REPORTED, invented))?;
    assert!(!text.contains("h1.example"), "{text}");
    assert!(
        text.contains("app/orders: `orders-api` reported more than 20 hosts"),
        "{text}"
    );
    Ok(())
}

#[test]
fn an_accepted_webhook_comes_from_its_declared_sender_an_app_or_a_stranger() -> Result<()> {
    let mut map = Graph::from_json(DECLARED)?;
    let app: NodeId = "app/orders".parse()?;
    let sender: NodeId = "external/example-mail".parse()?;
    let mut declared = Edge::new(sender, app, EdgeKind::Http, "https");
    declared.external = Some(ExternalCall {
        direction: Direction::Inbound,
        service: Some("bounces".to_owned()),
        hosts: BTreeSet::new(),
        personal_data: Answer::Yes,
        data: BTreeSet::new(),
        active: Answer::Unknown,
    });
    declared.evidence.insert(Evidence {
        kind: EvidenceType::DataInventory,
        object: None,
        file: Some("orders/data-inventory.toml".to_owned()),
        detail: Some("[ingress.bounces]".to_owned()),
    });
    map.add_edge(declared)?;
    let (root, request) = checkout(&map.to_json()?)?;
    let cluster = Cluster::of_the_map().with(
        WEBHOOKS,
        ["bounces", "suite-hub", "stranger"].map(|sender| webhook("orders-testing", "api", sender)),
    );
    let lines = observe(&request, &cluster)?;
    let text = fs::read_to_string(root.path().join(OBSERVED_PATH))?;
    for from in [
        "external/example-mail",
        "app/suite-hub",
        "external/unknown:stranger",
    ] {
        assert_eq!(
            proof(&edge(&text, from, "app/orders")?),
            [EvidenceType::Metric]
        );
    }
    let known = "external/example-mail -> app/orders (bounces)";
    assert!(!lines.iter().any(|line| line.ends_with(known)), "{lines:?}");
    let stranger = "seen, not declared: external/unknown:stranger -> app/orders (stranger)";
    assert!(lines.iter().any(|line| line == stranger), "{lines:?}");
    Ok(())
}

#[test]
fn an_address_in_a_trace_stays_out_of_the_file() -> Result<()> {
    let cluster = Cluster::of_the_map().with(
        REPORTED,
        [
            pair("orders-testing/orders-api", "192.0.2.7"),
            pair("orders-testing/orders-api", "[2001:db8::1]"),
        ],
    );
    let (_, text) = observed(&cluster)?;
    assert!(
        !text.contains("192.0.2.7") && !text.contains("2001"),
        "{text}"
    );
    Ok(())
}

#[test]
fn a_missing_or_wrong_cluster_is_an_error() -> Result<()> {
    let (root, mut request) = checkout(DECLARED)?;
    request.kubeconfig = root.path().join("missing.yaml");
    let cluster = busy();
    let error = observe(&request, &cluster).err().context("an error")?;
    assert!(error.to_string().contains("no kubeconfig"), "{error}");
    assert!(cluster.commands.borrow().is_empty());

    let other = busy().with(NAMESPACES, [json!({"namespace": "shop"})]);
    assert!(error_of(&other)?.contains("so it is another cluster"));
    assert!(error_of(&Broken("connection refused", false))?.contains("connection refused"));
    let refused = r#"{"status":"error","error":"query timed out"}"#;
    assert!(error_of(&Broken(refused, true))?.contains("query timed out"));
    Ok(())
}

#[test]
fn every_query_names_the_kubeconfig() -> Result<()> {
    let cluster = busy();
    observed(&cluster)?;
    let commands = cluster.commands.borrow();
    assert!(!commands.is_empty());
    for command in commands.iter() {
        let [flag, file, ..] = command.as_slice() else {
            bail!("{command:?} names no kubeconfig");
        };
        assert_eq!(flag, "--kubeconfig");
        assert!(file.ends_with(KUBECONFIG), "{file}");
    }
    Ok(())
}

#[test]
fn counted_calls_without_the_recording_rule_are_an_error() -> Result<()> {
    let cluster = Cluster::of_the_map().with(COUNTED, [json!({"namespace": "orders-testing"})]);
    assert!(error_of(&cluster)?.contains("install the recording rules"));
    let quiet = observed(&Cluster::of_the_map())?;
    assert_eq!(
        quiet.0.first().map(String::as_str),
        Some("declared and seen: 0")
    );
    Ok(())
}

#[test]
fn the_rule_lists_every_declared_destination_of_every_namespace() -> Result<()> {
    let mut map = Graph::from_json(DECLARED)?;
    let orders: NodeId = "app/orders".parse()?;
    let mut node = Node::new(orders);
    node.members.insert("ns/orders-production".to_owned());
    let mail = edge(DECLARED, "app/orders", "external/example-mail")?;
    let entry = mail.evidence.first().context("an inventory entry")?;
    let mut without_arrow = entry.clone();
    without_arrow.detail = Some("[egress.self]".to_owned());
    node.evidence.insert(without_arrow);
    map.add_node(node)?;

    let (root, mut request) = checkout(&map.to_json()?)?;
    request.destinations_rule = Some(PathBuf::from("destinations.yaml"));
    observe(&request, &busy())?;
    insta::assert_snapshot!(fs::read_to_string(root.path().join("destinations.yaml"))?);
    Ok(())
}
