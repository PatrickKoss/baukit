use std::{
    collections::{BTreeMap, BTreeSet},
    net::IpAddr,
};

use anyhow::{Result, ensure};

use super::{
    declared::{Declared, only},
    prometheus::{Call, Pair, Traffic, Webhook},
};
use crate::platform::graph::{
    Answer, Direction, Edge, EdgeKind, Evidence, EvidenceType, ExternalCall, Graph, NodeId, Source,
};

const EGRESS_METRIC: &str = "Metric/egress_requests_total";
const WEBHOOK_METRIC: &str = "Metric/webhook_requests_total";
const SERVICE_GRAPH_METRIC: &str = "Metric/traces_service_graph_request_total";
/// What `baukit-egress` writes for a host that no operator listed.
const USER_CHOSEN: &str = "user-chosen";
/// What the service graph writes for a callee without a host.
const UNKNOWN: &str = "unknown";
/// What the service graph writes for a pod without a Deployment.
const NO_DEPLOYMENT: &str = "other";
/// The names under which the baukit crates and the products call an identity provider.
const IDENTITY_DESTINATIONS: [&str; 7] = [
    "clerk-jwks",
    "idp",
    "jwks-readiness",
    "keycloak-admin",
    "mcp-introspection",
    "oidc",
    "userinfo",
];
/// The metric lets a client list 20 hosts. A workload that reports more invents them.
const MAX_UNLISTED_HOSTS: usize = 20;

/// The calls that were seen, as a map of its own.
pub fn graph(declared: &Declared, traffic: &Traffic) -> Result<Graph> {
    let mut graph = Graph::new(Source::Observed, &declared.scope);
    add_missing_namespaces(declared, traffic, &mut graph)?;
    graph.add_gap(
        "a call counts as seen for 90 days, and only since the recording rules are installed",
    );
    graph.add_gap(
        "only calls that baukit-egress or a webhook route counts and calls with a trace are \
         observed, nothing looks for other connections",
    );
    for call in &traffic.calls {
        add_call(declared, traffic, call, &mut graph)?;
    }
    for webhook in &traffic.webhooks {
        add_webhook(declared, webhook, &mut graph)?;
    }
    for pair in &traffic.proven {
        add_proven(declared, pair, &mut graph)?;
    }
    add_reported(declared, &traffic.reported, &mut graph)?;
    Ok(graph)
}

fn add_missing_namespaces(declared: &Declared, traffic: &Traffic, graph: &mut Graph) -> Result<()> {
    let expected: BTreeSet<&str> = declared.app_namespaces().collect();
    let missing: BTreeSet<&str> = expected
        .iter()
        .copied()
        .filter(|namespace| !traffic.namespaces.contains(*namespace))
        .collect();
    ensure!(
        missing.len() < expected.len(),
        "this cluster has none of the app namespaces of the map ({}), so it is another cluster",
        expected.into_iter().collect::<Vec<_>>().join(", ")
    );
    for namespace in missing {
        graph.add_gap(format!(
            "the cluster has no namespace {namespace}, so no call of it was seen"
        ));
    }
    Ok(())
}

fn add_call(declared: &Declared, traffic: &Traffic, call: &Call, graph: &mut Graph) -> Result<()> {
    let Some(caller) = declared.node(&call.namespace, &call.container) else {
        graph.add_gap(not_on_the_map(&call.namespace));
        return Ok(());
    };
    if NodeId::unknown_destination(&call.destination).is_err() {
        graph.add_gap(format!(
            "{caller}: calls of a destination were seen whose name the map cannot write"
        ));
        return Ok(());
    }
    let hosts = traffic
        .hosts
        .get(&(call.namespace.clone(), call.destination.clone()));
    let callee = match callee_of(declared, caller, &call.destination, hosts) {
        Callee::Node(node) => node,
        Callee::Several => {
            graph.add_gap(format!(
                "{caller}: calls of `{}` were seen, and the metric does not say which of its \
                 recipients they reach",
                call.destination
            ));
            return Ok(());
        }
        Callee::NoName => {
            graph.add_gap(format!(
                "{caller}: calls of a destination were seen whose name the map cannot write"
            ));
            return Ok(());
        }
    };
    if callee == *caller {
        return Ok(());
    }
    let mut edge = declared
        .of_destination(caller, &call.destination)
        .find(|edge| edge.to == callee)
        .or_else(|| {
            let mut edges = declared.between(caller, &callee);
            edges.find(|edge| edge.external.is_none())
        })
        .map_or_else(
            || new_call(caller, &callee, Some(&call.destination)),
            observed_copy,
        );
    edge.from_components.insert(call.container.clone());
    edge.evidence.insert(Evidence {
        kind: EvidenceType::Metric,
        object: Some(EGRESS_METRIC.to_owned()),
        file: None,
        detail: Some(call.destination.clone()),
    });
    graph.add_edge(edge)
}

enum Callee {
    Node(NodeId),
    Several,
    NoName,
}

/// Whom a destination reaches. The inventory and the configured hosts must agree when both name
/// someone, or else the hosts are right, because the client uses them.
fn callee_of(
    declared: &Declared,
    caller: &NodeId,
    destination: &str,
    hosts: Option<&BTreeSet<String>>,
) -> Callee {
    let hosts = || hosts.into_iter().flatten().map(String::as_str);
    let stated: BTreeSet<&NodeId> = declared
        .of_destination(caller, destination)
        .map(|edge| &edge.to)
        .collect();
    let known: BTreeSet<&NodeId> = hosts()
        .filter_map(|host| declared.node_of_host(host))
        .collect();
    let named = only(stated.intersection(&known).copied())
        .or_else(|| only(known.iter().copied()))
        .or_else(|| only(stated.iter().copied()));
    if let Some(node) = named {
        return Callee::Node(node.clone());
    }
    if !stated.is_empty() || !known.is_empty() {
        return Callee::Several;
    }
    if hosts().any(|host| host == USER_CHOSEN) {
        return Callee::Node(NodeId::user_chosen());
    }
    let unlisted = only(hosts()).and_then(|host| NodeId::unlisted_host(host).ok());
    if let Some(node) = unlisted {
        return Callee::Node(node);
    }
    if IDENTITY_DESTINATIONS.contains(&destination) {
        return Callee::Node(NodeId::unresolved_identity_provider());
    }
    NodeId::unknown_destination(destination).map_or(Callee::NoName, Callee::Node)
}

fn add_webhook(declared: &Declared, webhook: &Webhook, graph: &mut Graph) -> Result<()> {
    let Some(app) = declared.node(&webhook.namespace, &webhook.container) else {
        graph.add_gap(not_on_the_map(&webhook.namespace));
        return Ok(());
    };
    let mut edge = if let Some(edge) = declared.webhook(app, &webhook.sender) {
        observed_copy(edge)
    } else if let Some(sender) = declared.app_named(&webhook.sender) {
        if sender == app {
            return Ok(());
        }
        let known = declared
            .between(sender, app)
            .find(|edge| edge.kind == EdgeKind::Event);
        known.map_or_else(
            || Edge::new(sender.clone(), app.clone(), EdgeKind::Event, "https"),
            observed_copy,
        )
    } else if let Ok(sender) = NodeId::unknown_destination(&webhook.sender) {
        let mut edge = Edge::new(sender, app.clone(), EdgeKind::Http, "https");
        edge.external = Some(call(Direction::Inbound, Some(&webhook.sender)));
        edge
    } else {
        graph.add_gap(format!(
            "{app}: a webhook was accepted whose sender has a name that the map cannot write"
        ));
        return Ok(());
    };
    edge.to_components.insert(webhook.container.clone());
    edge.evidence.insert(Evidence {
        kind: EvidenceType::Metric,
        object: Some(WEBHOOK_METRIC.to_owned()),
        file: None,
        detail: Some(webhook.sender.clone()),
    });
    graph.add_edge(edge)
}

fn add_proven(declared: &Declared, pair: &Pair, graph: &mut Graph) -> Result<()> {
    let ends = (workload(&pair.client), workload(&pair.server));
    let (Some((from_namespace, from)), Some((to_namespace, to))) = ends else {
        return Ok(());
    };
    let caller = declared.node(from_namespace, from);
    let callee = declared.node(to_namespace, to);
    for (node, namespace) in [(caller, from_namespace), (callee, to_namespace)] {
        if node.is_none() {
            graph.add_gap(not_on_the_map(namespace));
        }
    }
    let (Some(caller), Some(callee)) = (caller, callee) else {
        return Ok(());
    };
    if caller == callee {
        return Ok(());
    }
    let mut edge = declared
        .between(caller, callee)
        .next()
        .map_or_else(|| new_call(caller, callee, None), observed_copy);
    edge.from_components.extend(component(caller, from));
    edge.to_components.extend(component(callee, to));
    edge.evidence.insert(Evidence {
        kind: EvidenceType::Trace,
        object: Some(if to == NO_DEPLOYMENT {
            format!("Namespace/{to_namespace}")
        } else {
            format!("Deployment/{to_namespace}/{to}")
        }),
        file: None,
        detail: None,
    });
    graph.add_edge(edge)
}

/// Adds the calls whose callee only the caller names. The caller itself comes from the Kubernetes
/// API, so an invented host shows who invented it.
fn add_reported(declared: &Declared, reported: &BTreeSet<Pair>, graph: &mut Graph) -> Result<()> {
    let mut unlisted: BTreeMap<(&NodeId, &str), BTreeSet<NodeId>> = BTreeMap::new();
    for pair in reported {
        let Some((namespace, name)) = workload(&pair.client) else {
            continue;
        };
        let Some(caller) = declared.node(namespace, name) else {
            graph.add_gap(not_on_the_map(namespace));
            continue;
        };
        let host = pair.server.to_ascii_lowercase();
        if host == USER_CHOSEN {
            add_report(declared, caller, name, &NodeId::user_chosen(), graph)?;
        } else if let Some(callee) = declared.node_of_host(&host) {
            add_report(declared, caller, name, callee, graph)?;
        } else if host == UNKNOWN || host.parse::<IpAddr>().is_ok() {
            graph.add_gap(format!(
                "{caller}: calls were seen in traces without the name of the callee"
            ));
        } else if let Ok(callee) = NodeId::unlisted_host(&host) {
            unlisted.entry((caller, name)).or_default().insert(callee);
        } else {
            graph.add_gap(format!(
                "{caller}: calls to a host were reported whose name the map cannot write"
            ));
        }
    }
    for ((caller, name), callees) in unlisted {
        if callees.len() > MAX_UNLISTED_HOSTS {
            graph.add_gap(format!(
                "{caller}: `{name}` reported more than {MAX_UNLISTED_HOSTS} hosts that nobody \
                 listed, so the map leaves them out; find out why it does that"
            ));
            continue;
        }
        for callee in callees {
            add_report(declared, caller, name, &callee, graph)?;
        }
    }
    Ok(())
}

fn add_report(
    declared: &Declared,
    caller: &NodeId,
    workload: &str,
    callee: &NodeId,
    graph: &mut Graph,
) -> Result<()> {
    if caller == callee {
        return Ok(());
    }
    let mut edge = only(declared.between(caller, callee))
        .map(observed_copy)
        .or_else(|| {
            let seen = graph
                .edges()
                .filter(|edge| edge.from == *caller && edge.to == *callee);
            only(seen).map(observed_copy)
        })
        .unwrap_or_else(|| new_call(caller, callee, None));
    if let Some(call) = &mut edge.external {
        call.active = Answer::Unknown;
    }
    edge.from_components.extend(component(caller, workload));
    edge.evidence.insert(Evidence {
        kind: EvidenceType::CallerReport,
        object: Some(SERVICE_GRAPH_METRIC.to_owned()),
        file: None,
        detail: None,
    });
    graph.add_edge(edge)
}

/// An edge with the key of `edge`, so that the two join on the map, and none of its evidence.
fn observed_copy(edge: &Edge) -> Edge {
    let mut copy = Edge::new(
        edge.from.clone(),
        edge.to.clone(),
        edge.kind,
        &edge.protocol,
    );
    copy.port = edge.port;
    copy.external = edge
        .external
        .as_ref()
        .map(|known| call(known.direction, known.service.as_deref()));
    copy
}

fn new_call(from: &NodeId, to: &NodeId, destination: Option<&str>) -> Edge {
    let mut edge = Edge::new(from.clone(), to.clone(), EdgeKind::Http, "https");
    edge.external = to
        .is_external()
        .then(|| call(Direction::Outbound, destination));
    edge
}

fn call(direction: Direction, service: Option<&str>) -> ExternalCall {
    ExternalCall {
        direction,
        service: service.map(str::to_owned),
        hosts: BTreeSet::new(),
        personal_data: Answer::Unknown,
        data: BTreeSet::new(),
        active: Answer::Yes,
    }
}

fn workload(name: &str) -> Option<(&str, &str)> {
    name.split_once('/')
}

/// The part of a Deployment's name that the node's name does not say.
fn component(node: &NodeId, deployment: &str) -> Option<String> {
    let rest = deployment
        .strip_prefix(node.name())
        .and_then(|rest| rest.strip_prefix('-'))
        .unwrap_or(deployment);
    (deployment != NO_DEPLOYMENT).then(|| rest.to_owned())
}

fn not_on_the_map(namespace: &str) -> String {
    format!("calls from or to the namespace {namespace} were seen, and no node of the map has it")
}
