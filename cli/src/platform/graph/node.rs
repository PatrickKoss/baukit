use std::{collections::BTreeSet, fmt, str::FromStr};

use anyhow::{Error, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use super::Evidence;

const HOST_PREFIX: &str = "host:";
const UNKNOWN_PREFIX: &str = "unknown:";
const USER_CHOSEN: &str = "user-chosen";
const UNRESOLVED_IDENTITY_PROVIDER: &str = "unresolved-identity-provider";

/// What a node stands for. It is the first part of the node's id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NodeKind {
    Actor,
    App,
    External,
    Platform,
}

impl NodeKind {
    fn prefix(self) -> &'static str {
        match self {
            Self::Actor => "actor",
            Self::App => "app",
            Self::External => "external",
            Self::Platform => "platform",
        }
    }
}

/// `app/<name>`, `platform/<name>`, `actor/<name>` or `external/<recipient>`, in lower case and
/// without the environment. Three more forms name an external service that no recipient fits:
/// `external/host:<host>`, `external/unknown:<destination>` and the two fixed ids of
/// [`NodeId::user_chosen`] and [`NodeId::unresolved_identity_provider`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct NodeId {
    kind: NodeKind,
    name: String,
}

impl NodeId {
    /// # Errors
    ///
    /// Fails when `name` is not lower case letters, digits, `.`, `_` and `-`.
    pub fn new(kind: NodeKind, name: &str) -> Result<Self> {
        let plain = match kind {
            NodeKind::External => name
                .strip_prefix(HOST_PREFIX)
                .or_else(|| name.strip_prefix(UNKNOWN_PREFIX))
                .unwrap_or(name),
            NodeKind::Actor | NodeKind::App | NodeKind::Platform => name,
        };
        let allowed = |character: char| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || matches!(character, '.' | '_' | '-')
        };
        ensure!(
            !plain.is_empty() && plain.chars().all(allowed),
            "`{}/{name}` is no node id: a name has lower case letters, digits, `.`, `_` and `-`",
            kind.prefix()
        );
        Ok(Self {
            kind,
            name: name.to_owned(),
        })
    }

    /// A host that no recipient lists.
    ///
    /// # Errors
    ///
    /// Fails when `host` is no host name in lower case.
    pub fn unlisted_host(host: &str) -> Result<Self> {
        Self::new(NodeKind::External, &format!("{HOST_PREFIX}{host}"))
    }

    /// A destination that a metric names and no inventory declares.
    ///
    /// # Errors
    ///
    /// Fails like [`NodeId::new`].
    pub fn unknown_destination(name: &str) -> Result<Self> {
        Self::new(NodeKind::External, &format!("{UNKNOWN_PREFIX}{name}"))
    }

    /// All addresses that users type, such as a feed or a webhook.
    #[must_use]
    pub fn user_chosen() -> Self {
        Self {
            kind: NodeKind::External,
            name: USER_CHOSEN.to_owned(),
        }
    }

    /// An identity provider that was called, while no source says which one.
    #[must_use]
    pub fn unresolved_identity_provider() -> Self {
        Self {
            kind: NodeKind::External,
            name: UNRESOLVED_IDENTITY_PROVIDER.to_owned(),
        }
    }

    #[must_use]
    pub fn kind(&self) -> NodeKind {
        self.kind
    }

    /// The id without its kind.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn is_external(&self) -> bool {
        self.kind == NodeKind::External
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}/{}", self.kind.prefix(), self.name)
    }
}

impl FromStr for NodeId {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let Some((prefix, name)) = text.split_once('/') else {
            bail!("`{text}` is no node id: it has no kind");
        };
        let kind = match prefix {
            "actor" => NodeKind::Actor,
            "app" => NodeKind::App,
            "external" => NodeKind::External,
            "platform" => NodeKind::Platform,
            _ => bail!("`{text}` is no node id: `{prefix}` is no kind of node"),
        };
        Self::new(kind, name)
    }
}

impl TryFrom<String> for NodeId {
    type Error = Error;

    fn try_from(text: String) -> Result<Self> {
        text.parse()
    }
}

impl From<NodeId> for String {
    fn from(id: NodeId) -> Self {
        id.to_string()
    }
}

/// How an app's data inventory classifies an external recipient.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    Subprocessor,
    ThirdParty,
    OwnInfrastructure,
}

/// One app, platform part, person or external company.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub id: NodeId,
    /// The name in the pictures. Without one they show the name part of the id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The box of the node in a picture, such as `data` or `identity`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// `ns/<namespace>`, or `ns/<namespace>/<pod app name>` when several nodes share a namespace.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub members: BTreeSet<String>,
    /// The hosts of an external recipient, exact or as `*.suffix`.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub hosts: BTreeSet<String>,
    /// Every role an inventory gives the recipient. Two apps may differ.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub roles: BTreeSet<Role>,
    /// Every location an inventory gives the recipient.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub locations: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub evidence: BTreeSet<Evidence>,
}

impl Node {
    #[must_use]
    pub fn new(id: NodeId) -> Self {
        Self {
            id,
            name: None,
            group: None,
            members: BTreeSet::new(),
            hosts: BTreeSet::new(),
            roles: BTreeSet::new(),
            locations: BTreeSet::new(),
            evidence: BTreeSet::new(),
        }
    }

    /// The text a picture shows.
    #[must_use]
    pub fn label(&self) -> &str {
        self.name.as_deref().unwrap_or_else(|| self.id.name())
    }

    pub(super) fn join(&mut self, other: Self) -> Result<()> {
        join_text(&self.id, "name", &mut self.name, other.name)?;
        join_text(&self.id, "group", &mut self.group, other.group)?;
        self.members.extend(other.members);
        self.hosts.extend(other.hosts);
        self.roles.extend(other.roles);
        self.locations.extend(other.locations);
        self.evidence.extend(other.evidence);
        Ok(())
    }
}

fn join_text(
    id: &NodeId,
    field: &str,
    mine: &mut Option<String>,
    other: Option<String>,
) -> Result<()> {
    match (mine.as_deref(), other) {
        (Some(mine), Some(other)) if mine != other => {
            bail!("two sources give {id} a different {field}: `{mine}` and `{other}`")
        }
        (None, other) => *mine = other,
        (Some(_), _) => {}
    }
    Ok(())
}
