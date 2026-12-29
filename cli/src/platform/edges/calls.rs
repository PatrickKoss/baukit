//! Calls that an object asks for by its kind: routes, labels that open a policy, and monitors.

use std::collections::BTreeSet;

use anyhow::Result;
use serde_json::Value;

use super::{
    cluster::{Callee, Cluster, PortName, evidence},
    policies::{Limits, Side, listed_ports, names},
};
use crate::{
    platform::{
        graph::{Edge, EdgeKind, EvidenceType, Graph, NodeId},
        object::{items, labels, reference, selects, text, texts},
    },
    policy::namespace_of,
};

/// A pod asks for a shared service with a label such as `baukit.dev/postgres-client: "true"`.
const CLIENT_LABEL: &str = "-client";
const MONITORING: &str = "monitoring.coreos.com";

/// The kind and the protocol of a call. The port decides, then the scheme of the address, and
/// `hint` is the name of the variable or label that asks for the call.
pub fn protocol_of(port: Option<u16>, scheme: Option<&str>, hint: &str) -> (EdgeKind, String) {
    let by_port = match port {
        Some(4317 | 4318) => Some((EdgeKind::Telemetry, "otlp")),
        Some(5432) => Some((EdgeKind::Data, "postgresql")),
        Some(6379 | 26379) => Some((EdgeKind::Data, "redis")),
        _ => None,
    };
    let by_scheme = match scheme {
        Some("postgres" | "postgresql") => Some((EdgeKind::Data, "postgresql")),
        Some("redis" | "rediss") => Some((EdgeKind::Data, "redis")),
        Some("amqp" | "amqps" | "nats") => Some((EdgeKind::Event, scheme.unwrap_or_default())),
        _ => None,
    };
    let is_storage = hint
        .split(|character: char| !character.is_ascii_alphanumeric())
        .any(|word| word.eq_ignore_ascii_case("s3") || word.eq_ignore_ascii_case("storage"));
    let by_hint = is_storage.then_some((EdgeKind::Data, "s3"));
    let (kind, protocol) = by_port
        .or(by_scheme)
        .or(by_hint)
        .unwrap_or((EdgeKind::Http, scheme.unwrap_or("http")));
    (kind, protocol.to_owned())
}

/// The proxy calls the pods behind every host that it serves.
pub fn add_routes(cluster: &Cluster<'_>, graph: &mut Graph) -> Result<()> {
    for (host, backends) in &cluster.hosts {
        for backend in backends {
            let Some(proxy) = &backend.proxy else {
                continue;
            };
            if *proxy == backend.callee.node {
                continue;
            }
            let mut edge = Edge::new(
                proxy.clone(),
                backend.callee.node.clone(),
                EdgeKind::Http,
                "http",
            );
            edge.port = backend.callee.port;
            edge.to_components.extend(backend.callee.component.clone());
            edge.evidence
                .insert(evidence(EvidenceType::Route, &backend.route, Some(host)));
            graph.add_edge(edge)?;
        }
    }
    Ok(())
}

/// A pod that carries the label which a policy of a shared service demands is its client.
pub fn add_client_labels(cluster: &Cluster<'_>, graph: &mut Graph) -> Result<()> {
    for callee in &cluster.workloads {
        for (_, rule) in Limits::of(cluster, callee, Side::Ingress).rules() {
            for entry in Side::Ingress.peers(rule) {
                let Some(label) = client_label(entry) else {
                    continue;
                };
                let callers = cluster.workloads.iter().filter(|caller| {
                    caller.node != callee.node && names(cluster, entry, &callee.namespace, caller)
                });
                for caller in callers {
                    for port in listed_ports(rule, callee) {
                        let (kind, protocol) = protocol_of(Some(port), None, &label);
                        let mut edge =
                            Edge::new(caller.node.clone(), callee.node.clone(), kind, &protocol);
                        edge.port = Some(port);
                        edge.from_components.insert(caller.component.clone());
                        edge.to_components.insert(callee.component.clone());
                        edge.evidence
                            .insert(caller.evidence(EvidenceType::Label, &label));
                        graph.add_edge(edge)?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn client_label(entry: &Value) -> Option<String> {
    labels(entry, "/podSelector/matchLabels")
        .into_iter()
        .find(|(key, value)| key.ends_with(CLIENT_LABEL) && value == "true")
        .map(|(key, _)| key)
}

/// Prometheus reads the pods that a `ServiceMonitor` or `PodMonitor` selects.
pub fn add_monitors(cluster: &Cluster<'_>, graph: &mut Graph) -> Result<()> {
    let readers: BTreeSet<&NodeId> = cluster
        .workloads
        .iter()
        .filter(|workload| workload.is_custom && workload.app_name() == Some("prometheus"))
        .map(|workload| &workload.node)
        .collect();
    let monitors: Vec<&Value> = ["ServiceMonitor", "PodMonitor"]
        .iter()
        .flat_map(|kind| cluster.objects(MONITORING, kind))
        .collect();
    if readers.is_empty() && !monitors.is_empty() {
        graph.add_gap(
            "no Prometheus is rendered, so the map does not say who reads the ServiceMonitors and \
             PodMonitors",
        );
    }
    for monitor in monitors {
        let targets = scraped(cluster, monitor)?;
        if targets.is_empty() {
            graph.add_gap(format!(
                "{} selects nothing that is rendered",
                reference(monitor)
            ));
        }
        for (callee, scheme) in targets {
            for reader in readers.iter().filter(|reader| ***reader != callee.node) {
                let mut edge = Edge::new(
                    (*reader).clone(),
                    callee.node.clone(),
                    EdgeKind::Telemetry,
                    &scheme,
                );
                edge.port = callee.port;
                edge.from_components.insert("prometheus".to_owned());
                edge.to_components.extend(callee.component.clone());
                edge.evidence
                    .insert(evidence(EvidenceType::Monitor, &reference(monitor), None));
                graph.add_edge(edge)?;
            }
        }
    }
    Ok(())
}

fn scraped(cluster: &Cluster<'_>, monitor: &Value) -> Result<Vec<(Callee, String)>> {
    let own = namespace_of(monitor).unwrap_or_default();
    let any = monitor.pointer("/spec/namespaceSelector/any") == Some(&Value::Bool(true));
    let named: BTreeSet<&str> = texts(monitor, "/spec/namespaceSelector/matchNames").collect();
    let covers = |namespace: &str| {
        any || named.contains(namespace) || (named.is_empty() && namespace == own)
    };
    let selector = monitor.pointer("/spec/selector").unwrap_or(&Value::Null);
    let mut found = Vec::new();
    for endpoint in items(monitor, "/spec/endpoints") {
        let scheme = text(endpoint, "/scheme").unwrap_or("http").to_lowercase();
        let port =
            PortName::at(endpoint, "/port").or_else(|| PortName::at(endpoint, "/targetPort"));
        for ((namespace, name), service) in &cluster.services {
            if covers(&service.namespace) && selects(selector, &service.labels) {
                let callee = cluster.callee(namespace, name, port.as_ref())?;
                found.extend(callee.map(|callee| (callee, scheme.clone())));
            }
        }
    }
    for endpoint in items(monitor, "/spec/podMetricsEndpoints") {
        let scheme = text(endpoint, "/scheme").unwrap_or("http").to_lowercase();
        for workload in &cluster.workloads {
            if covers(&workload.namespace) && selects(selector, &workload.labels) {
                let port = match PortName::at(endpoint, "/port") {
                    Some(PortName::Name(name)) => workload.port_named(&name),
                    Some(PortName::Number(number)) => Some(number),
                    None => None,
                };
                let callee = Callee {
                    node: workload.node.clone(),
                    component: Some(workload.component.clone()),
                    port,
                    is_rendered: true,
                };
                found.push((callee, scheme.clone()));
            }
        }
    }
    Ok(found)
}
