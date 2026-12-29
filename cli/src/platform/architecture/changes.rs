//! Says in words how two maps differ.

use std::collections::{BTreeMap, BTreeSet};

use crate::platform::graph::{Edge, EdgeKind, Graph};

/// The arrow of an edge for a person: both ends, its kind and the kind of a custom resource.
fn arrow(edge: &Edge) -> String {
    let kind = match edge.via.first() {
        Some(resource) if edge.kind == EdgeKind::CustomResource => {
            format!("{} {resource}", edge.kind.name())
        }
        _ => edge.kind.name().to_owned(),
    };
    format!("{} -> {} ({kind})", edge.from, edge.to)
}

fn arrows(graph: &Graph) -> BTreeMap<String, Vec<&Edge>> {
    let mut arrows: BTreeMap<String, Vec<&Edge>> = BTreeMap::new();
    for edge in graph.edges() {
        arrows.entry(arrow(edge)).or_default().push(edge);
    }
    arrows
}

/// One line per arrow, node and gap that only one of the maps has. An arrow in both of them with
/// other ports or evidence gets a line only when no arrow came or went, because a moved address also
/// takes its evidence away from the arrow that stays.
pub fn between(committed: &Graph, fresh: &Graph) -> Vec<String> {
    let mut lines = Vec::new();
    if committed.scope() != fresh.scope() {
        lines.push(format!(
            "the committed map shows `{}`, not `{}`",
            committed.scope(),
            fresh.scope()
        ));
    }
    let (old, new) = (arrows(committed), arrows(fresh));
    let added = new.keys().filter(|arrow| !old.contains_key(*arrow));
    let gone = old.keys().filter(|arrow| !new.contains_key(*arrow));
    let moved: Vec<String> = added
        .map(|arrow| format!("new arrow: {arrow}"))
        .chain(gone.map(|arrow| format!("arrow gone: {arrow}")))
        .collect();
    let same_ends: Vec<String> = new
        .iter()
        .filter(|(arrow, edges)| old.get(*arrow).is_some_and(|old| old != *edges))
        .map(|(arrow, _)| format!("arrow with other details: {arrow}"))
        .collect();
    if moved.is_empty() {
        lines.extend(same_ends);
    } else {
        lines.extend(moved);
        if !same_ends.is_empty() {
            lines.push(format!(
                "arrows with other details: {}; the diff of the JSON file shows them",
                same_ends.len()
            ));
        }
    }
    lines.extend(texts("gap", &gaps(committed), &gaps(fresh)));
    lines.extend(nodes(committed, fresh));
    lines
}

fn gaps(graph: &Graph) -> BTreeSet<&str> {
    graph.gaps().collect()
}

fn texts(what: &str, old: &BTreeSet<&str>, new: &BTreeSet<&str>) -> Vec<String> {
    let added = new.difference(old);
    let gone = old.difference(new);
    added
        .map(|text| format!("new {what}: {text}"))
        .chain(gone.map(|text| format!("{what} gone: {text}")))
        .collect()
}

fn nodes(committed: &Graph, fresh: &Graph) -> Vec<String> {
    let old: BTreeMap<_, _> = committed.nodes().map(|node| (&node.id, node)).collect();
    let new: BTreeMap<_, _> = fresh.nodes().map(|node| (&node.id, node)).collect();
    let added = new.keys().filter(|id| !old.contains_key(*id));
    let gone = old.keys().filter(|id| !new.contains_key(*id));
    let changed = new
        .iter()
        .filter(|(id, node)| old.get(*id).is_some_and(|old| old != *node));
    added
        .map(|id| format!("new node: {id}"))
        .chain(gone.map(|id| format!("node gone: {id}")))
        .chain(changed.map(|(id, _)| format!("node with other details: {id}")))
        .collect()
}
