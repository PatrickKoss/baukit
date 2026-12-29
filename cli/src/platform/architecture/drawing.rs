//! One picture as data: arrows between nodes, and the boxes that hold nodes with the same arrows.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    architecture::mermaid::{self, Flowchart, Line},
    platform::graph::{Direction, Edge, EdgeKind, EvidenceType, Graph, Level, NodeId, NodeKind},
};

const HOST_PREFIX: &str = "host:";
const UNKNOWN_PREFIX: &str = "unknown:";
/// A box with more names puts several on one line.
const SINGLE_COLUMN: usize = 12;
const NAMES_PER_LINE: usize = 3;
/// The drawing program breaks a longer name into lines.
const UNBROKEN_NAME: usize = 18;
/// The text of an arrow to a callee that nothing but the calling pod names.
pub const REPORTED: &str = "reported by the caller";
const POPULAR: &str = "popular";
const STYLES: [(&str, &str); 5] = [
    ("actor", "fill:#ffffff,stroke:#5f6368,color:#202124"),
    ("app", "fill:#e6f0fd,stroke:#1a5fb4,color:#202124"),
    ("external", "fill:#fdf0e0,stroke:#b8621b,color:#202124"),
    ("platform", "fill:#eceff1,stroke:#546e7a,color:#202124"),
    (POPULAR, "fill:#1a5fb4,stroke:#0d3b73,color:#ffffff"),
];

/// What is known about the edges of an arrow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Fact {
    Declared,
    /// The calling pod names the callee, and nothing confirms it.
    Reported,
    /// Metrics or traces show the call.
    Seen,
    /// The network shows packets, not what they are for.
    Flow,
    /// An object asks, nobody calls.
    Request,
}

/// Every edge from one node to another, as one arrow.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Arrow {
    labels: BTreeSet<String>,
    facts: BTreeSet<Fact>,
}

impl Arrow {
    fn add(&mut self, edge: &Edge) {
        self.labels.extend(label_of(edge));
        if edge.kind == EdgeKind::CustomResource {
            self.facts.insert(Fact::Request);
        }
        self.facts.extend(
            edge.evidence
                .iter()
                .filter_map(|evidence| fact(evidence.kind)),
        );
    }

    fn is_reported(&self) -> bool {
        self.facts.contains(&Fact::Reported) && !self.facts.contains(&Fact::Seen)
    }

    fn line(&self) -> Line {
        let has = |fact| self.facts.contains(&fact);
        if has(Fact::Request) {
            Line::Dashed
        } else if has(Fact::Seen) || (has(Fact::Declared) && has(Fact::Flow)) {
            Line::Solid
        } else if has(Fact::Declared) {
            Line::Dotted
        } else {
            Line::DashedGrey
        }
    }
}

fn fact(evidence: EvidenceType) -> Option<Fact> {
    match (evidence, evidence.level()) {
        (EvidenceType::Flow, _) => Some(Fact::Flow),
        (EvidenceType::CallerReport, _) => Some(Fact::Reported),
        (_, Level::Observed) => Some(Fact::Seen),
        (_, Level::Configured | Level::Stated) => Some(Fact::Declared),
        (_, Level::Allowed) => None,
    }
}

/// What an arrow says about its edge. A plain HTTP call says nothing.
fn label_of(edge: &Edge) -> Option<String> {
    if edge.kind == EdgeKind::CustomResource {
        let kind = edge.via.first()?;
        return Some(kind.rsplit('/').next().unwrap_or(kind).to_owned());
    }
    if is_from_client(edge) {
        return Some("from the browser or phone".to_owned());
    }
    let is_inbound = edge
        .external
        .as_ref()
        .is_some_and(|call| call.direction == Direction::Inbound);
    if is_inbound {
        return Some("webhook".to_owned());
    }
    match edge.kind {
        EdgeKind::Http | EdgeKind::CustomResource => None,
        EdgeKind::Data => Some(edge.protocol.clone()),
        EdgeKind::Telemetry => Some("telemetry".to_owned()),
        EdgeKind::Event => Some("events".to_owned()),
        EdgeKind::Network => Some(match edge.port {
            Some(port) => format!("port {port}"),
            None => edge.protocol.clone(),
        }),
    }
}

/// Whether only the calling pod says that this call exists.
pub fn is_only_reported(edge: &Edge) -> bool {
    edge.evidence
        .iter()
        .all(|evidence| evidence.kind == EvidenceType::CallerReport)
}

pub fn is_from_client(edge: &Edge) -> bool {
    match &edge.external {
        Some(call) => call.direction == Direction::Client,
        None => edge
            .evidence
            .iter()
            .all(|evidence| evidence.kind == EvidenceType::BrowserOrigin),
    }
}

/// The name of a node for a person.
pub fn name(graph: &Graph, id: &NodeId) -> String {
    let found = graph.nodes().find(|node| node.id == *id);
    let label = found.map_or_else(|| id.name(), |node| node.label());
    if let Some(host) = label.strip_prefix(HOST_PREFIX) {
        host.to_owned()
    } else if let Some(unknown) = label.strip_prefix(UNKNOWN_PREFIX) {
        format!("{unknown} (unknown destination)")
    } else {
        label.to_owned()
    }
}

/// The arrows of one picture.
#[derive(Debug, Default)]
pub struct Drawing {
    arrows: BTreeMap<(NodeId, NodeId), Arrow>,
    popular: BTreeSet<NodeId>,
}

/// The arrows of one node: the other end, whether the arrow leaves the node, and the arrow.
type Relations<'a> = BTreeSet<(&'a NodeId, bool, &'a Arrow)>;

impl Drawing {
    pub fn of<'a>(edges: impl IntoIterator<Item = &'a Edge>) -> Self {
        let mut drawing = Self::default();
        for edge in edges {
            let ends = (edge.from.clone(), edge.to.clone());
            drawing.arrows.entry(ends).or_default().add(edge);
        }
        drawing
    }

    pub fn highlight(mut self, nodes: impl IntoIterator<Item = NodeId>) -> Self {
        self.popular.extend(nodes);
        self
    }

    pub fn is_empty(&self) -> bool {
        self.arrows.is_empty()
    }

    /// Nodes of one kind with the same arrows share a box. No arrow can end at a part of a box: two
    /// nodes with an arrow between them never have the same arrows.
    pub fn boxes(&self) -> Vec<BTreeSet<NodeId>> {
        let mut relations: BTreeMap<&NodeId, Relations<'_>> = BTreeMap::new();
        for ((from, to), arrow) in &self.arrows {
            relations.entry(from).or_default().insert((to, true, arrow));
            relations
                .entry(to)
                .or_default()
                .insert((from, false, arrow));
        }
        let mut boxes: BTreeMap<(NodeKind, Relations<'_>), BTreeSet<NodeId>> = BTreeMap::new();
        for (node, arrows) in relations {
            boxes
                .entry((node.kind(), arrows))
                .or_default()
                .insert(node.clone());
        }
        let mut boxes: Vec<BTreeSet<NodeId>> = boxes.into_values().collect();
        boxes.sort();
        boxes
    }

    /// The Mermaid block.
    pub fn mermaid(&self, graph: &Graph) -> String {
        let mut chart = Flowchart::default();
        let mut box_of: BTreeMap<NodeId, String> = BTreeMap::new();
        let mut taken = BTreeSet::new();
        let mut kinds = BTreeSet::new();
        for members in self.boxes() {
            let Some(first) = members.first() else {
                continue;
            };
            let mut id = mermaid::id("", &first.to_string());
            while !taken.insert(id.clone()) {
                id.push_str("_x");
            }
            let class = if members.iter().any(|node| self.popular.contains(node)) {
                POPULAR
            } else {
                class_of(first.kind())
            };
            kinds.insert(class);
            let names: Vec<String> = members.iter().map(|node| name(graph, node)).collect();
            let lines = in_lines(&names);
            let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
            chart.node_of_class(&id, &lines, class);
            box_of.extend(members.into_iter().map(|node| (node, id.clone())));
        }
        let mut drawn = BTreeSet::new();
        for ((from, to), arrow) in &self.arrows {
            let (Some(from), Some(to)) = (box_of.get(from), box_of.get(to)) else {
                continue;
            };
            if drawn.insert((from, to)) {
                let labels: Vec<&str> = arrow
                    .labels
                    .iter()
                    .map(String::as_str)
                    .chain(arrow.is_reported().then_some(REPORTED))
                    .collect();
                chart.arrow(from, to, &labels, arrow.line());
            }
        }
        for (class, style) in STYLES.iter().filter(|(class, _)| kinds.contains(class)) {
            chart.class(class, style);
        }
        chart.finish()
    }
}

fn class_of(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::Actor => "actor",
        NodeKind::App => "app",
        NodeKind::External => "external",
        NodeKind::Platform => "platform",
    }
}

fn in_lines(names: &[String]) -> Vec<String> {
    let is_broken = names
        .iter()
        .any(|name| name.chars().count() > UNBROKEN_NAME);
    if is_broken && names.len() > 1 {
        return names.iter().map(|name| format!("· {name}")).collect();
    }
    let per_line = if names.len() > SINGLE_COLUMN {
        NAMES_PER_LINE
    } else {
        1
    };
    names
        .chunks(per_line)
        .map(|names| names.join(", "))
        .collect()
}
