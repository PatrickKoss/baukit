use std::collections::BTreeSet;

use anyhow::{Context, Result};
use serde_json::{Value, json};

use crate::platform::graph::{Edge, EvidenceType, Graph, NodeId, NodeKind};

const HEADER: &str = "# Written by `baukit platform architecture --write`. Do not edit.\n";
const RECORD: &str = "baukit:egress_destination_declared:info";

/// A `PrometheusRule` with one series for every destination that an app declares, in each of its
/// namespaces. The alert `BaukitEgressDestinationUndeclared` compares the calls with it.
///
/// # Errors
///
/// Fails when serialization fails.
pub fn destinations_rule(map: &Graph) -> Result<String> {
    let mut declared: BTreeSet<(&str, &str)> = BTreeSet::new();
    for node in map.nodes().filter(|node| node.id.kind() == NodeKind::App) {
        let names = names_of(map, &node.id);
        for namespace in node
            .members
            .iter()
            .filter_map(|member| member.strip_prefix("ns/")?.split('/').next())
        {
            declared.extend(names.iter().map(|name| (namespace, *name)));
        }
    }
    let rules: Vec<Value> = declared
        .into_iter()
        .map(|(namespace, destination)| {
            json!({
                "record": RECORD,
                "expr": "vector(1)",
                "labels": {"namespace": namespace, "destination": destination},
            })
        })
        .collect();
    let rule = json!({
        "apiVersion": "monitoring.coreos.com/v1",
        "kind": "PrometheusRule",
        "metadata": {
            "name": "baukit-declared-destinations",
            "namespace": "observability",
            "labels": {"app.kubernetes.io/part-of": "baukit-platform"},
        },
        "spec": {"groups": [{"name": "baukit-declared-destinations", "interval": "5m", "rules": rules}]},
    });
    let text = serde_yaml_ng::to_string(&rule).context("writing the rule")?;
    Ok(format!("{HEADER}{text}"))
}

fn names_of<'a>(map: &'a Graph, app: &NodeId) -> BTreeSet<&'a str> {
    let without_arrow = map
        .nodes()
        .filter(|node| node.id == *app)
        .flat_map(|node| &node.evidence)
        .filter(|evidence| evidence.kind == EvidenceType::DataInventory)
        .filter_map(|evidence| destination(evidence.detail.as_deref()?));
    map.edges()
        .filter(|edge| edge.from == *app)
        .flat_map(destinations)
        .chain(without_arrow)
        .collect()
}

/// The inventory entries that declare a call.
pub fn destinations(edge: &Edge) -> impl Iterator<Item = &str> {
    edge.evidence
        .iter()
        .filter(|evidence| evidence.kind == EvidenceType::DataInventory)
        .filter_map(|evidence| destination(evidence.detail.as_deref()?))
}

/// The name in `[egress.<name>]`.
fn destination(detail: &str) -> Option<&str> {
    detail.strip_prefix("[egress.")?.strip_suffix(']')
}
