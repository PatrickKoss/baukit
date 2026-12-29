//! The edge format that every source of the platform map writes, and the rules that join two
//! sources. A [`Graph`] sorts everything it holds, so its JSON doesn't depend on the input order.

mod edge;
mod node;

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use edge::EdgeKey;
pub use edge::{Answer, Direction, Edge, EdgeKind, Evidence, EvidenceType, ExternalCall, Level};
pub use node::{Node, NodeId, NodeKind, Role};

/// The version of the JSON file.
pub const SCHEMA_VERSION: u32 = 1;

/// Which side of the map wrote a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    Declared,
    Observed,
    CustomResource,
    Merged,
}

/// The nodes and edges of one cluster or environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Graph {
    source: Source,
    scope: String,
    nodes: BTreeMap<NodeId, Node>,
    edges: BTreeMap<EdgeKey, Edge>,
    gaps: BTreeSet<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GraphFile {
    schema_version: u32,
    source: Source,
    scope: String,
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    gaps: Vec<String>,
}

impl Graph {
    #[must_use]
    pub fn new(source: Source, scope: &str) -> Self {
        Self {
            source,
            scope: scope.to_owned(),
            nodes: BTreeMap::new(),
            edges: BTreeMap::new(),
            gaps: BTreeSet::new(),
        }
    }

    #[must_use]
    pub fn source(&self) -> Source {
        self.source
    }

    #[must_use]
    pub fn scope(&self) -> &str {
        &self.scope
    }

    /// The nodes, sorted by id.
    pub fn nodes(&self) -> impl Iterator<Item = &Node> {
        self.nodes.values()
    }

    /// The edges, sorted by their ends, kind, protocol and port.
    pub fn edges(&self) -> impl Iterator<Item = &Edge> {
        self.edges.values()
    }

    /// What the source could not see, sorted.
    pub fn gaps(&self) -> impl Iterator<Item = &str> {
        self.gaps.iter().map(String::as_str)
    }

    /// Adds a node, or joins it with the node of the same id.
    ///
    /// # Errors
    ///
    /// Fails when both nodes have a name or a group and these differ.
    pub fn add_node(&mut self, node: Node) -> Result<()> {
        match self.nodes.entry(node.id.clone()) {
            Entry::Vacant(entry) => {
                entry.insert(node);
                Ok(())
            }
            Entry::Occupied(mut entry) => entry.get_mut().join(node),
        }
    }

    /// Adds an edge, or joins it with the edge that has the same ends, kind, protocol, port,
    /// direction and service. Two custom resource kinds between the same nodes stay two edges.
    /// An end that is no node yet becomes one.
    ///
    /// # Errors
    ///
    /// Fails when the edge breaks a rule of the format, such as an edge without evidence.
    pub fn add_edge(&mut self, edge: Edge) -> Result<()> {
        edge.validate()
            .with_context(|| format!("the edge from {} to {}", edge.from, edge.to))?;
        for end in [&edge.from, &edge.to] {
            self.nodes
                .entry(end.clone())
                .or_insert_with(|| Node::new(end.clone()));
        }
        match self.edges.entry(edge.key()) {
            Entry::Vacant(entry) => {
                entry.insert(edge);
            }
            Entry::Occupied(mut entry) => entry.get_mut().join(edge),
        }
        Ok(())
    }

    pub fn add_gap(&mut self, gap: impl Into<String>) {
        self.gaps.insert(gap.into());
    }

    /// Joins the graphs of several sources. The order of `graphs` doesn't change the result.
    ///
    /// # Errors
    ///
    /// Fails without a graph, when two graphs describe different scopes, or when two sources give a
    /// node different names or groups.
    pub fn merge(graphs: impl IntoIterator<Item = Self>) -> Result<Self> {
        let mut graphs = graphs.into_iter();
        let Some(mut merged) = graphs.next() else {
            bail!("there is no graph to merge");
        };
        merged.source = Source::Merged;
        for graph in graphs {
            ensure!(
                graph.scope == merged.scope,
                "a map shows one scope, these files show `{}` and `{}`",
                merged.scope,
                graph.scope
            );
            for node in graph.nodes.into_values() {
                merged.add_node(node)?;
            }
            for edge in graph.edges.into_values() {
                merged.add_edge(edge)?;
            }
            merged.gaps.extend(graph.gaps);
        }
        Ok(merged)
    }

    /// The file: two spaces of indentation and a newline at the end.
    ///
    /// # Errors
    ///
    /// Fails when serialization fails.
    pub fn to_json(&self) -> Result<String> {
        let file = GraphFile {
            schema_version: SCHEMA_VERSION,
            source: self.source,
            scope: self.scope.clone(),
            nodes: self.nodes.values().cloned().collect(),
            edges: self.edges.values().cloned().collect(),
            gaps: self.gaps.iter().cloned().collect(),
        };
        let mut text = serde_json::to_string_pretty(&file).context("writing the platform map")?;
        text.push('\n');
        Ok(text)
    }

    /// Reads a file that [`Graph::to_json`] or another source wrote.
    ///
    /// # Errors
    ///
    /// Fails on another schema version, an unknown field, an edge that breaks a rule of the format or
    /// a level that its evidence does not support.
    pub fn from_json(text: &str) -> Result<Self> {
        let file: GraphFile = serde_json::from_str(text).context("parsing a platform map")?;
        ensure!(
            file.schema_version == SCHEMA_VERSION,
            "the platform map has schema version {}, this baukit reads {SCHEMA_VERSION}",
            file.schema_version
        );
        let mut graph = Self::new(file.source, &file.scope);
        for node in file.nodes {
            graph.add_node(node)?;
        }
        for edge in file.edges {
            graph.add_edge(edge)?;
        }
        graph.gaps.extend(file.gaps);
        Ok(graph)
    }
}

#[cfg(test)]
mod tests;
