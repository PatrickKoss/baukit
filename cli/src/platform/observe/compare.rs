use std::collections::BTreeSet;

use super::declared::Declared;
use crate::platform::graph::{Edge, EdgeKind, Graph, NodeKind};

/// Compares arrows, not ports, because no metric names a port.
pub fn lines(declared: &Declared, observed: &Graph) -> Vec<String> {
    let is_same = |one: &Edge, other: &Edge| {
        one.from == other.from
            && one.to == other.to
            && match (service(one), service(other)) {
                (Some(one), Some(other)) => one == other,
                _ => true,
            }
    };
    let expected: Vec<&Edge> = declared
        .edges()
        .iter()
        .filter(|edge| is_observable(edge))
        .collect();
    let (seen, never): (Vec<&Edge>, Vec<&Edge>) = expected
        .into_iter()
        .partition(|edge| observed.edges().any(|found| is_same(edge, found)));
    let undeclared = observed
        .edges()
        .filter(|found| !declared.edges().iter().any(|edge| is_same(edge, found)));
    let seen: BTreeSet<String> = seen.into_iter().map(name).collect();
    let mut lines = vec![format!("declared and seen: {}", seen.len())];
    lines.extend(listed("declared, never seen", never.into_iter()));
    lines.extend(listed("seen, not declared", undeclared));
    lines
}

/// Whether a call would show. Platform parts do not use `baukit-egress`, and a database call has
/// no span with a callee.
fn is_observable(edge: &Edge) -> bool {
    let is_of_an_app = edge.from.kind() == NodeKind::App
        || (edge.from.is_external() && edge.to.kind() == NodeKind::App);
    is_of_an_app && matches!(edge.kind, EdgeKind::Http | EdgeKind::Event)
}

fn listed<'a>(class: &str, edges: impl Iterator<Item = &'a Edge>) -> Vec<String> {
    let names: BTreeSet<String> = edges.map(name).collect();
    names
        .into_iter()
        .map(|name| format!("{class}: {name}"))
        .collect()
}

fn name(edge: &Edge) -> String {
    let ends = format!("{} -> {}", edge.from, edge.to);
    match service(edge) {
        Some(service) => format!("{ends} ({service})"),
        None => ends,
    }
}

fn service(edge: &Edge) -> Option<&str> {
    edge.external.as_ref()?.service.as_deref()
}
