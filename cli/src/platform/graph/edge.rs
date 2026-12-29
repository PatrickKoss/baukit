use std::{
    collections::BTreeSet,
    path::{Component, Path},
};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use super::NodeId;

/// What flows over an edge. `Network` means that only the port is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EdgeKind {
    Http,
    Data,
    Telemetry,
    Event,
    CustomResource,
    Network,
}

impl EdgeKind {
    /// The name in the JSON file.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Data => "data",
            Self::Telemetry => "telemetry",
            Self::Event => "event",
            Self::CustomResource => "custom-resource",
            Self::Network => "network",
        }
    }
}

/// How strong the evidence for an edge is, weakest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Level {
    /// A policy or a role permits it. Nothing says that it happens.
    Allowed,
    /// A manifest carries the address of the callee, or an object asks its controller for something.
    Configured,
    /// A person wrote the relation down.
    Stated,
    /// Traffic was seen.
    Observed,
}

/// Where a piece of evidence comes from. The type decides its [`Level`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EvidenceType {
    NetworkPolicy,
    Rbac,
    /// An address in an environment variable, an argument or a `ConfigMap`.
    Address,
    Route,
    /// A pod label that opens the policy of a shared service.
    Label,
    /// A `ServiceMonitor` or `PodMonitor`.
    Monitor,
    /// Any other object of the rendered files, such as a custom resource.
    Manifest,
    /// An entry in the list of origins the browser may call.
    BrowserOrigin,
    DataInventory,
    Metric,
    /// A trace in which both ends sent a span from their own address.
    Trace,
    /// A trace in which only the caller names the callee. A pod can report a host that it never
    /// called, so this proves the caller and not the callee.
    CallerReport,
    Flow,
}

impl EvidenceType {
    #[must_use]
    pub fn level(self) -> Level {
        match self {
            Self::NetworkPolicy | Self::Rbac => Level::Allowed,
            Self::Address
            | Self::Route
            | Self::Label
            | Self::Monitor
            | Self::Manifest
            | Self::BrowserOrigin => Level::Configured,
            Self::DataInventory => Level::Stated,
            Self::Metric | Self::Trace | Self::CallerReport | Self::Flow => Level::Observed,
        }
    }
}

/// Why the map believes in a node or an edge. It never holds a value that could be a secret.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    #[serde(rename = "type")]
    pub kind: EvidenceType,
    /// `<Kind>/<namespace>/<name>`, or `<Kind>/<name>` for a cluster-scoped object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object: Option<String>,
    /// A path relative to the root of the repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// A short text such as the name of the variable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl Evidence {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.object.is_some() || self.file.is_some(),
            "evidence names an object or a file"
        );
        if let Some(file) = &self.file {
            ensure!(
                Path::new(file)
                    .components()
                    .all(|part| matches!(part, Component::Normal(_))),
                "evidence names a path below the repository root, not `{file}`"
            );
        }
        Ok(())
    }
}

/// Who starts a call that leaves or enters the platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Direction {
    /// A pod calls the external service.
    Outbound,
    /// The external service calls the app, as a webhook does.
    Inbound,
    /// The browser or the phone calls the external service, no pod does.
    Client,
}

/// An answer that joins to the stronger one: `yes`, then `no`, then `unknown`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Answer {
    #[default]
    Unknown,
    No,
    Yes,
}

/// What an edge to or from an external service says in addition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalCall {
    pub direction: Direction,
    /// What is called at the recipient, such as `push`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub hosts: BTreeSet<String>,
    pub personal_data: Answer,
    /// The data classes of the inventory.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub data: BTreeSet<String>,
    /// `no` when the integration is off in this environment.
    pub active: Answer,
}

/// One caller and one callee. For a custom resource the caller is the owner of the object and the
/// callee is the controller that acts on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "EdgeFile", into = "EdgeFile")]
pub struct Edge {
    pub from: NodeId,
    pub to: NodeId,
    pub kind: EdgeKind,
    /// Lower case, such as `https`, `postgresql` or `k8s-api`.
    pub protocol: String,
    /// The port at the callee's pod, not the port of its Service.
    pub port: Option<u16>,
    pub from_components: BTreeSet<String>,
    pub to_components: BTreeSet<String>,
    /// The proxies in between, or the one `<group>/<Kind>` of a custom resource.
    pub via: BTreeSet<String>,
    /// The nodes a controller makes this call for.
    pub on_behalf_of: BTreeSet<NodeId>,
    /// Set exactly when one end is external.
    pub external: Option<ExternalCall>,
    pub evidence: BTreeSet<Evidence>,
}

/// The JSON of an [`Edge`]. It spells out the level, which readers want and the evidence decides.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EdgeFile {
    from: NodeId,
    to: NodeId,
    kind: EdgeKind,
    protocol: String,
    port: Option<u16>,
    level: Level,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    from_components: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    to_components: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    via: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    on_behalf_of: BTreeSet<NodeId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    external: Option<ExternalCall>,
    evidence: BTreeSet<Evidence>,
}

/// Two edges with the same key are one edge.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct EdgeKey {
    from: NodeId,
    to: NodeId,
    kind: EdgeKind,
    protocol: String,
    port: Option<u16>,
    direction: Option<Direction>,
    service: Option<String>,
    resource: Option<String>,
}

impl Edge {
    #[must_use]
    pub fn new(from: NodeId, to: NodeId, kind: EdgeKind, protocol: &str) -> Self {
        Self {
            from,
            to,
            kind,
            protocol: protocol.to_owned(),
            port: None,
            from_components: BTreeSet::new(),
            to_components: BTreeSet::new(),
            via: BTreeSet::new(),
            on_behalf_of: BTreeSet::new(),
            external: None,
            evidence: BTreeSet::new(),
        }
    }

    /// The strongest level of the evidence.
    #[must_use]
    pub fn level(&self) -> Level {
        self.evidence
            .iter()
            .map(|evidence| evidence.kind.level())
            .max()
            .unwrap_or(Level::Allowed)
    }

    /// Whether any evidence has this level. An edge that was observed and that no policy allows
    /// is a finding, and [`Edge::level`] alone does not show it.
    #[must_use]
    pub fn has_level(&self, level: Level) -> bool {
        self.evidence
            .iter()
            .any(|evidence| evidence.kind.level() == level)
    }

    pub(super) fn key(&self) -> EdgeKey {
        EdgeKey {
            from: self.from.clone(),
            to: self.to.clone(),
            kind: self.kind,
            protocol: self.protocol.clone(),
            port: self.port,
            direction: self.external.as_ref().map(|call| call.direction),
            service: self.external.as_ref().and_then(|call| call.service.clone()),
            resource: (self.kind == EdgeKind::CustomResource)
                .then(|| self.via.first().cloned())
                .flatten(),
        }
    }

    pub(super) fn validate(&self) -> Result<()> {
        ensure!(self.from != self.to, "a node has no edge to itself");
        ensure!(!self.evidence.is_empty(), "an edge needs evidence");
        for evidence in &self.evidence {
            evidence.validate()?;
        }
        ensure!(
            !self.protocol.is_empty() && !self.protocol.contains(char::is_uppercase),
            "`{}` is no protocol in lower case",
            self.protocol
        );
        ensure!(
            self.kind != EdgeKind::CustomResource || self.via.len() == 1,
            "an edge through a custom resource names its one kind in `via`"
        );
        self.validate_external()
    }

    fn validate_external(&self) -> Result<()> {
        let ends = (self.from.is_external(), self.to.is_external());
        let Some(call) = &self.external else {
            ensure!(
                ends == (false, false),
                "an edge with an external end needs `external`"
            );
            return Ok(());
        };
        let expected = match call.direction {
            Direction::Inbound => (true, false),
            Direction::Outbound | Direction::Client => (false, true),
        };
        ensure!(
            ends == expected,
            "the direction does not fit the external end"
        );
        ensure!(
            call.data.is_empty() || call.personal_data == Answer::Yes,
            "an edge with data classes carries personal data"
        );
        Ok(())
    }

    /// Joins an edge with the same key.
    pub(super) fn join(&mut self, other: Self) {
        self.from_components.extend(other.from_components);
        self.to_components.extend(other.to_components);
        self.via.extend(other.via);
        self.on_behalf_of.extend(other.on_behalf_of);
        self.evidence.extend(other.evidence);
        if let (Some(mine), Some(other)) = (&mut self.external, other.external) {
            mine.hosts.extend(other.hosts);
            mine.data.extend(other.data);
            mine.personal_data = mine.personal_data.max(other.personal_data);
            mine.active = mine.active.max(other.active);
        }
    }
}

impl From<Edge> for EdgeFile {
    fn from(edge: Edge) -> Self {
        Self {
            level: edge.level(),
            from: edge.from,
            to: edge.to,
            kind: edge.kind,
            protocol: edge.protocol,
            port: edge.port,
            from_components: edge.from_components,
            to_components: edge.to_components,
            via: edge.via,
            on_behalf_of: edge.on_behalf_of,
            external: edge.external,
            evidence: edge.evidence,
        }
    }
}

impl TryFrom<EdgeFile> for Edge {
    type Error = anyhow::Error;

    fn try_from(file: EdgeFile) -> Result<Self> {
        let level = file.level;
        let edge = Self {
            from: file.from,
            to: file.to,
            kind: file.kind,
            protocol: file.protocol,
            port: file.port,
            from_components: file.from_components,
            to_components: file.to_components,
            via: file.via,
            on_behalf_of: file.on_behalf_of,
            external: file.external,
            evidence: file.evidence,
        };
        ensure!(
            edge.level() == level,
            "the edge from {} to {} has another level than its strongest evidence",
            edge.from,
            edge.to
        );
        Ok(edge)
    }
}
