//! Evaluates the network policies on both sides of a call.

use std::collections::BTreeSet;

use anyhow::Result;
use serde_json::Value;

use super::{
    cluster::{Cluster, PortName, evidence},
    workloads::{Workload, is_tcp},
};
use crate::{
    platform::{
        graph::{Edge, EdgeKind, Evidence, EvidenceType, Graph},
        object::{items, port_at, reference, selects, text, texts},
    },
    policy::namespace_of,
};

const DNS: u16 = 53;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Ingress,
    Egress,
}

impl Side {
    fn name(self) -> &'static str {
        match self {
            Self::Ingress => "Ingress",
            Self::Egress => "Egress",
        }
    }

    fn rules(self, policy: &Value) -> &[Value] {
        match self {
            Self::Ingress => items(policy, "/spec/ingress"),
            Self::Egress => items(policy, "/spec/egress"),
        }
    }

    pub fn peers(self, rule: &Value) -> &[Value] {
        match self {
            Self::Ingress => items(rule, "/from"),
            Self::Egress => items(rule, "/to"),
        }
    }

    fn applies(self, policy: &Value) -> bool {
        let mut types = texts(policy, "/spec/policyTypes").peekable();
        if types.peek().is_some() {
            return types.any(|kind| kind == self.name());
        }
        self == Self::Ingress || policy.pointer("/spec/egress").is_some()
    }
}

/// The policies that limit one side of a workload.
pub struct Limits<'a> {
    side: Side,
    policies: Vec<&'a Value>,
}

impl<'a> Limits<'a> {
    pub fn of(cluster: &'a Cluster<'_>, workload: &Workload, side: Side) -> Self {
        let policies = cluster.policies.iter().filter(|policy| {
            namespace_of(policy) == Some(&workload.namespace)
                && side.applies(policy)
                && selects(
                    policy.pointer("/spec/podSelector").unwrap_or(&Value::Null),
                    &workload.labels,
                )
        });
        Self {
            side,
            policies: policies.collect(),
        }
    }

    pub fn rules(&self) -> impl Iterator<Item = (&'a Value, &'a Value)> {
        let side = self.side;
        self.policies
            .iter()
            .flat_map(move |policy| side.rules(policy).iter().map(move |rule| (*policy, rule)))
    }

    /// What this side permits towards `peer`, or `None` when no policy limits it.
    fn towards(
        &self,
        cluster: &Cluster<'_>,
        own: &Workload,
        peer: &Workload,
    ) -> Option<Vec<(&'a Value, &'a Value)>> {
        if self.policies.is_empty() {
            return None;
        }
        let matching = self.rules().filter(|(_, rule)| {
            let peers = self.side.peers(rule);
            peers.is_empty()
                || peers
                    .iter()
                    .any(|entry| names(cluster, entry, &own.namespace, peer))
        });
        Some(matching.collect())
    }
}

/// Whether one entry of `from` or `to` names the pods of `peer`.
pub fn names(cluster: &Cluster<'_>, entry: &Value, own_namespace: &str, peer: &Workload) -> bool {
    if let Some(block) = text(entry, "/ipBlock/cidr") {
        let address = block.strip_suffix("/32").unwrap_or(block);
        return cluster.services.values().any(|service| {
            service.address.as_deref() == Some(address)
                && service
                    .workload
                    .and_then(|at| cluster.workloads.get(at))
                    .is_some_and(|found| std::ptr::eq(found, peer))
        });
    }
    let namespace_fits = match entry.pointer("/namespaceSelector") {
        Some(selector) => cluster
            .places
            .labels(&peer.namespace)
            .is_some_and(|labels| selects(selector, labels)),
        None => peer.namespace == own_namespace,
    };
    namespace_fits
        && entry
            .pointer("/podSelector")
            .is_none_or(|selector| selects(selector, &peer.labels))
}

/// The ports that a rule lists as single numbers, with names looked up at the callee.
pub fn listed_ports(rule: &Value, callee: &Workload) -> BTreeSet<u16> {
    items(rule, "/ports")
        .iter()
        .filter(|port| is_tcp(port) && port.pointer("/endPort").is_none())
        .filter_map(|port| match PortName::at(port, "/port")? {
            PortName::Number(number) => Some(number),
            PortName::Name(name) => callee.port_named(&name),
        })
        .collect()
}

fn permits(rule: &Value, port: u16, callee: &Workload) -> bool {
    let ports = items(rule, "/ports");
    ports.is_empty()
        || listed_ports(rule, callee).contains(&port)
        || ports.iter().filter(|entry| is_tcp(entry)).any(|entry| {
            match (port_at(entry, "/port"), port_at(entry, "/endPort")) {
                (None, _) => entry.pointer("/port").is_none(),
                (Some(first), Some(last)) => (first..=last).contains(&port),
                (Some(_), None) => false,
            }
        })
}

/// Adds an edge for every port on which the policies of both sides permit a call. When neither side
/// has a policy, nothing states that the call is meant to be possible, so that is a gap.
pub fn add(cluster: &Cluster<'_>, graph: &mut Graph) -> Result<()> {
    let limits: Vec<_> = cluster
        .workloads
        .iter()
        .map(|workload| {
            (
                workload,
                Limits::of(cluster, workload, Side::Egress),
                Limits::of(cluster, workload, Side::Ingress),
            )
        })
        .collect();
    for (caller, egress, _) in &limits {
        for (callee, _, ingress) in &limits {
            if caller.node == callee.node {
                continue;
            }
            let out = egress.towards(cluster, caller, callee);
            let into = ingress.towards(cluster, callee, caller);
            add_pair(caller, callee, out.as_deref(), into.as_deref(), graph)?;
        }
    }
    for (workload, _, ingress) in &limits {
        if ingress.policies.is_empty() && workload.is_served() {
            graph.add_gap(format!(
                "no network policy limits who may call {} in {}, so the map shows no allowed call \
                 to it from pods without one",
                workload.component, workload.namespace
            ));
        }
    }
    record_unmatched_peers(cluster, graph);
    Ok(())
}

fn record_unmatched_peers(cluster: &Cluster<'_>, graph: &mut Graph) {
    for policy in &cluster.policies {
        for side in [Side::Egress, Side::Ingress] {
            if !side.applies(policy) {
                continue;
            }
            for rule in side.rules(policy) {
                for entry in side.peers(rule) {
                    if let Some(block) = text(entry, "/ipBlock/cidr") {
                        let address = block.strip_suffix("/32").unwrap_or(block);
                        let matched = cluster.services.values().any(|service| {
                            service.address.as_deref() == Some(address)
                                && service.workload.is_some()
                        });
                        if !matched {
                            graph.add_gap(format!(
                                "{} allows ipBlock {block}, which matches no rendered Service",
                                reference(policy)
                            ));
                        }
                    } else if let Some(selector) = entry.pointer("/namespaceSelector")
                        && !cluster.places.has_match(selector)
                    {
                        graph.add_gap(format!(
                            "{} has a namespaceSelector that matches no rendered namespace",
                            reference(policy)
                        ));
                    }
                }
            }
        }
    }
}

fn add_pair(
    caller: &Workload,
    callee: &Workload,
    out: Option<&[(&Value, &Value)]>,
    into: Option<&[(&Value, &Value)]>,
    graph: &mut Graph,
) -> Result<()> {
    if out.is_none() && into.is_none() {
        return Ok(());
    }
    let sides = [out, into];
    let permitted = |port: u16| {
        port != DNS
            && sides
                .iter()
                .flatten()
                .all(|rules| rules.iter().any(|(_, rule)| permits(rule, port, callee)))
    };
    let mut ports: BTreeSet<u16> = callee
        .ports
        .iter()
        .map(|port| port.number)
        .filter(|port| permitted(*port))
        .collect();
    if ports.is_empty() {
        let listed = sides.iter().copied().flatten().flatten();
        ports = listed
            .flat_map(|(_, rule)| listed_ports(rule, callee))
            .filter(|port| permitted(*port))
            .collect();
    }
    for port in ports {
        let mut edge = Edge::new(
            caller.node.clone(),
            callee.node.clone(),
            EdgeKind::Network,
            "tcp",
        );
        edge.port = Some(port);
        edge.from_components.insert(caller.component.clone());
        edge.to_components.insert(callee.component.clone());
        for (rules, side) in sides.iter().zip([Side::Egress, Side::Ingress]) {
            let used = rules.iter().copied().flatten();
            edge.evidence.extend(
                used.filter(|(_, rule)| permits(rule, port, callee))
                    .map(|(policy, _)| policy_evidence(policy, side)),
            );
        }
        graph.add_edge(edge)?;
    }
    Ok(())
}

fn policy_evidence(policy: &Value, side: Side) -> Evidence {
    evidence(
        EvidenceType::NetworkPolicy,
        &reference(policy),
        Some(&side.name().to_lowercase()),
    )
}
