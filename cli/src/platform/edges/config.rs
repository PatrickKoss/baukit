use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path},
};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

use super::kinds::KnownKind;
use crate::platform::graph::NodeId;

/// Where a GitOps repository keeps its [`MapConfig`], relative to its root.
pub const MAP_CONFIG_PATH: &str = "platform-map.toml";

const BUILT_IN: &str = include_str!("platform-map.toml");
const BUILT_IN_KINDS: &str = include_str!("kinds.toml");

/// The facts about a platform that no manifest states. It starts with those of baukit's own
/// platform parts.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapConfig {
    /// Where the `PrometheusRule` with every declared destination goes, relative to the root of the
    /// GitOps repository. Without it nobody writes one.
    #[serde(default)]
    pub destinations_rule: Option<String>,
    /// Exceptions from the rule that a namespace is one node. The first match counts.
    #[serde(default, rename = "member")]
    pub members: Vec<Member>,
    /// The heading under which a view lists a node.
    #[serde(default)]
    pub groups: BTreeMap<NodeId, String>,
    /// Variables that hold an address the app does not call, in addition to the ones the map knows.
    #[serde(default)]
    pub not_a_call: BTreeSet<String>,
    /// Who acts on a kind of custom resource, by `<group>/<Kind>`.
    #[serde(default)]
    pub kinds: BTreeMap<String, KnownKind>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub namespace: String,
    /// The label `app.kubernetes.io/name` or the name of one workload. Without it the entry covers
    /// the whole namespace.
    #[serde(default)]
    pub workload: Option<String>,
    pub node: NodeId,
}

impl MapConfig {
    /// The facts about baukit's platform parts alone.
    ///
    /// # Errors
    ///
    /// Fails when an embedded file does not parse.
    pub fn built_in() -> Result<Self> {
        let mut config: Self =
            toml::from_str(BUILT_IN).context("parsing the built-in platform-map.toml")?;
        config.kinds =
            toml::from_str(BUILT_IN_KINDS).context("parsing the built-in table of kinds")?;
        Ok(config)
    }

    /// Reads a `platform-map.toml`, whose entries go before the built-in ones.
    ///
    /// # Errors
    ///
    /// Fails when `text` has another shape or names a file outside the repository.
    pub fn from_toml(text: &str) -> Result<Self> {
        let mut own: Self =
            toml::from_str(text).with_context(|| format!("parsing {MAP_CONFIG_PATH}"))?;
        if let Some(path) = &own.destinations_rule {
            let mut parts = Path::new(path).components().peekable();
            ensure!(
                parts.peek().is_some() && parts.all(|part| matches!(part, Component::Normal(_))),
                "`destinations_rule` in {MAP_CONFIG_PATH} names a file below the root, not `{path}`"
            );
        }
        let built_in = Self::built_in()?;
        own.members.extend(built_in.members);
        for (node, group) in built_in.groups {
            own.groups.entry(node).or_insert(group);
        }
        for (kind, known) in built_in.kinds {
            own.kinds.entry(kind).or_insert(known);
        }
        Ok(own)
    }
}
