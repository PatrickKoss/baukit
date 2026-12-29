use std::collections::{BTreeMap, BTreeSet};

use crate::platform::graph::{
    Direction, Edge, EdgeKind, EvidenceType, Graph, Level, NodeId, NodeKind,
};

const NAMESPACE_MEMBER: &str = "ns/";
const WILDCARD: &str = "*.";
const CLUSTER_DOMAIN: [&str; 2] = [".svc.cluster.local", ".svc"];

/// The declared calls of the map, and the names by which traffic refers to its nodes.
pub struct Declared {
    pub scope: String,
    namespaces: BTreeMap<String, BTreeSet<NodeId>>,
    hosts: BTreeMap<String, BTreeSet<NodeId>>,
    edges: Vec<Edge>,
}

impl Declared {
    pub fn of(map: &Graph) -> Self {
        let mut found = Self {
            scope: map.scope().to_owned(),
            namespaces: BTreeMap::new(),
            hosts: BTreeMap::new(),
            edges: map
                .edges()
                .filter(|edge| is_declared_call(edge))
                .cloned()
                .collect(),
        };
        for node in map.nodes() {
            for member in &node.members {
                let Some(namespace) = member.strip_prefix(NAMESPACE_MEMBER) else {
                    continue;
                };
                let namespace = namespace.split('/').next().unwrap_or(namespace);
                let nodes = found.namespaces.entry(namespace.to_owned()).or_default();
                nodes.insert(node.id.clone());
            }
            for host in &node.hosts {
                let nodes = found.hosts.entry(host.clone()).or_default();
                nodes.insert(node.id.clone());
            }
        }
        for edge in &found.edges {
            for host in edge.external.iter().flat_map(|call| &call.hosts) {
                let nodes = found.hosts.entry(host.clone()).or_default();
                nodes.insert(edge.to.clone());
            }
        }
        found
    }

    pub fn edges(&self) -> &[Edge] {
        &self.edges
    }

    /// The namespaces of the apps.
    pub fn app_namespaces(&self) -> impl Iterator<Item = &str> {
        self.namespaces
            .iter()
            .filter(|(_, nodes)| nodes.iter().any(|node| node.kind() == NodeKind::App))
            .map(|(namespace, _)| namespace.as_str())
    }

    /// The node of a workload. A namespace that several nodes share needs the workload to have the
    /// name of one of them.
    pub fn node(&self, namespace: &str, workload: &str) -> Option<&NodeId> {
        let nodes = self.namespaces.get(namespace)?;
        only(nodes.iter()).or_else(|| nodes.iter().find(|node| node.name() == workload))
    }

    /// The node behind a host: the host itself, the longest wildcard, or a Service of the cluster.
    pub fn node_of_host(&self, host: &str) -> Option<&NodeId> {
        if let Some(nodes) = self.hosts.get(host) {
            return only(nodes.iter());
        }
        let wildcard = self
            .hosts
            .iter()
            .filter(|(pattern, _)| {
                pattern.strip_prefix(WILDCARD).is_some_and(|suffix| {
                    host.strip_suffix(suffix)
                        .is_some_and(|rest| rest.ends_with('.'))
                })
            })
            .max_by_key(|(pattern, _)| pattern.len());
        if let Some((_, nodes)) = wildcard {
            return only(nodes.iter());
        }
        let service = CLUSTER_DOMAIN
            .iter()
            .find_map(|domain| host.strip_suffix(domain))?;
        let (service, namespace) = service.split_once('.')?;
        self.node(namespace, service)
    }

    /// The calls that `[egress.<destination>]` of the caller's inventory declares.
    pub fn of_destination<'a>(
        &'a self,
        caller: &'a NodeId,
        destination: &'a str,
    ) -> impl Iterator<Item = &'a Edge> {
        self.edges.iter().filter(move |edge| {
            edge.from == *caller && destinations(edge).any(|declared| declared == destination)
        })
    }

    /// The call that `[ingress.<sender>]` of the inventory of `app` declares.
    pub fn webhook(&self, app: &NodeId, sender: &str) -> Option<&Edge> {
        self.edges.iter().find(|edge| {
            edge.to == *app
                && edge.external.as_ref().is_some_and(|call| {
                    call.direction == Direction::Inbound && call.service.as_deref() == Some(sender)
                })
        })
    }

    pub fn app_named(&self, name: &str) -> Option<&NodeId> {
        let mut nodes = self.namespaces.values().flatten();
        nodes.find(|node| node.kind() == NodeKind::App && node.name() == name)
    }

    pub fn between<'a>(
        &'a self,
        from: &'a NodeId,
        to: &'a NodeId,
    ) -> impl Iterator<Item = &'a Edge> {
        self.edges
            .iter()
            .filter(move |edge| edge.from == *from && edge.to == *to)
    }
}

/// The inventory entries that declare a call.
pub fn destinations(edge: &Edge) -> impl Iterator<Item = &str> {
    edge.evidence
        .iter()
        .filter(|evidence| evidence.kind == EvidenceType::DataInventory)
        .filter_map(|evidence| destination(evidence.detail.as_deref()?))
}

/// The name in `[egress.<name>]`.
pub fn destination(detail: &str) -> Option<&str> {
    detail.strip_prefix("[egress.")?.strip_suffix(']')
}

/// Whether a pod makes or gets this call according to a manifest or a person. A permission is no call, and
/// what an earlier run observed is no declaration.
fn is_declared_call(edge: &Edge) -> bool {
    let is_call = match edge.kind {
        EdgeKind::Http | EdgeKind::Data | EdgeKind::Telemetry | EdgeKind::Event => true,
        EdgeKind::CustomResource | EdgeKind::Network => false,
    };
    let has_an_end_in_a_pod = edge
        .external
        .as_ref()
        .is_none_or(|call| call.direction != Direction::Client);
    is_call
        && has_an_end_in_a_pod
        && (edge.has_level(Level::Configured) || edge.has_level(Level::Stated))
}

pub fn only<T>(mut items: impl Iterator<Item = T>) -> Option<T> {
    let first = items.next()?;
    items.next().is_none().then_some(first)
}
