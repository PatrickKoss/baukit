//! What the accounts of apps may do at the Kubernetes API. A right is no proof of a call.

use std::collections::BTreeSet;

use anyhow::Result;
use serde_json::Value;

use super::{
    cluster::{Cluster, evidence},
    kinds::{Plurals, is_built_in, kind_key},
};
use crate::{
    platform::{
        graph::{Edge, EdgeKind, EvidenceType, Graph, NodeId, NodeKind},
        object::{group_of, items, reference, text, texts},
    },
    policy::{kind_of, name_of, namespace_of},
};

const RBAC: &str = "rbac.authorization.k8s.io";
const WRITES: [&str; 5] = ["create", "update", "patch", "delete", "*"];
const WATCHES: [&str; 3] = ["list", "watch", "*"];
const WRITER: &str = "may write it";
const WATCHER: &str = "may watch it";
const KUBERNETES: &str = "kubernetes";
const PROTOCOL: &str = "k8s-api";

/// One kind that the account of an app may write or watch.
struct Right {
    app: NodeId,
    account: String,
    group: String,
    /// `<group>/<Kind>`.
    kind: String,
    writes: bool,
    watches: bool,
    /// The one namespace in which it holds, or `None` for all.
    namespace: Option<String>,
    binding: String,
}

impl Right {
    /// Whether it holds for a kind, which a rule may name with `*`. A rule for all groups says
    /// nothing about a single kind.
    fn names(&self, kind: &str) -> bool {
        self.kind == kind
            || (self.kind.ends_with("/*")
                && kind
                    .split_once('/')
                    .is_some_and(|(group, _)| group == self.group))
    }

    fn covers(&self, namespace: Option<&str>) -> bool {
        self.namespace.is_none() || self.namespace.as_deref() == namespace
    }

    fn meets(&self, other: &Self) -> bool {
        self.namespace.is_none() || other.covers(self.namespace.as_deref())
    }

    fn edge(&self, to: &NodeId, kind: &str, detail: &str) -> Edge {
        let mut edge = custom_resource(&self.app, to, kind);
        edge.evidence.insert(evidence(
            EvidenceType::Rbac,
            &self.binding,
            Some(&format!("{} {detail}", self.account)),
        ));
        edge
    }
}

pub struct Rights {
    found: Vec<Right>,
}

impl Rights {
    /// Reads the bindings of app accounts. It leaves out the accounts that Flux borrows to deploy
    /// and those that `CloudNativePG` makes for a database.
    pub fn new(cluster: &Cluster<'_>, graph: &mut Graph) -> Result<Self> {
        let plurals = Plurals::new(cluster);
        let borrowed = borrowed_accounts(cluster);
        let mut found = Vec::new();
        for kind in ["RoleBinding", "ClusterRoleBinding"] {
            for binding in cluster.objects(RBAC, kind) {
                let own = namespace_of(binding).unwrap_or_default();
                for subject in items(binding, "/subjects") {
                    let home = text(subject, "/namespace").unwrap_or(own);
                    let account = text(subject, "/name").unwrap_or_default();
                    let is_account = text(subject, "/kind") == Some("ServiceAccount");
                    if !is_account || borrowed.contains(&(home, account)) {
                        continue;
                    }
                    let app = cluster.places.node(home, &[account])?;
                    if app.kind() != NodeKind::App {
                        continue;
                    }
                    let Some(rules) = rules_of(cluster, binding) else {
                        graph.add_gap(format!(
                            "{} gives {app} a role that is not rendered, so the map does not say \
                             what its account may do",
                            reference(binding)
                        ));
                        continue;
                    };
                    for rule in rules {
                        found.extend(rights_of(rule, &plurals, &app, account, binding));
                    }
                }
            }
        }
        Ok(Self { found })
    }

    /// Whether the account of an app may watch objects of this kind.
    pub fn is_watched(&self, object: &Value) -> bool {
        let kind = kind_key(object);
        let namespace = namespace_of(object);
        self.found
            .iter()
            .any(|right| right.watches && right.names(&kind) && right.covers(namespace))
    }

    pub fn add(&self, cluster: &Cluster<'_>, graph: &mut Graph) -> Result<()> {
        let kubernetes = NodeId::new(NodeKind::Platform, KUBERNETES)?;
        for right in &self.found {
            if is_built_in(&right.group) {
                let detail = if right.writes { WRITER } else { WATCHER };
                graph.add_edge(right.edge(&kubernetes, &right.kind, detail))?;
            }
            for (kind, known) in cluster.kinds() {
                if !right.writes || !right.names(kind) {
                    continue;
                }
                for reader in &known.readers {
                    let namespace = right.namespace.as_deref().unwrap_or_default();
                    let to = cluster.reader(reader, namespace)?;
                    if let Some((to, _)) = to.filter(|(to, _)| *to != right.app) {
                        graph.add_edge(right.edge(&to, kind, WRITER))?;
                    }
                }
            }
        }
        for watcher in self.found.iter().filter(|right| right.watches) {
            self.add_owners(cluster, watcher, graph)?;
            self.add_writers(watcher, graph)?;
        }
        Ok(())
    }

    /// Adds the apps whose custom resources `watcher` sees.
    fn add_owners(&self, cluster: &Cluster<'_>, watcher: &Right, graph: &mut Graph) -> Result<()> {
        for found in &cluster.rendered.objects {
            let object = &found.object;
            let kind = kind_key(object);
            let is_seen = !is_built_in(group_of(object))
                && watcher.names(&kind)
                && watcher.covers(namespace_of(object));
            if !is_seen {
                continue;
            }
            if let Some(owner) = cluster
                .owner_of(found)?
                .filter(|owner| *owner != watcher.app)
            {
                let mut edge = custom_resource(&owner, &watcher.app, &kind);
                edge.evidence
                    .insert(evidence(EvidenceType::Manifest, &reference(object), None));
                graph.add_edge(edge)?;
            }
        }
        Ok(())
    }

    /// Adds the apps that may write what `watcher` sees.
    fn add_writers(&self, watcher: &Right, graph: &mut Graph) -> Result<()> {
        let writers = self
            .found
            .iter()
            .filter(|right| right.writes && right.app != watcher.app && right.meets(watcher));
        for writer in writers {
            let kind = if watcher.names(&writer.kind) {
                &writer.kind
            } else if writer.names(&watcher.kind) {
                &watcher.kind
            } else {
                continue;
            };
            let group = kind.split_once('/').map_or("", |(group, _)| group);
            if is_built_in(group) {
                continue;
            }
            let mut edge = writer.edge(&watcher.app, kind, WRITER);
            let own = watcher.edge(&writer.app, kind, WATCHER);
            edge.evidence.extend(own.evidence);
            graph.add_edge(edge)?;
        }
        Ok(())
    }
}

pub fn custom_resource(from: &NodeId, to: &NodeId, kind: &str) -> Edge {
    let mut edge = Edge::new(from.clone(), to.clone(), EdgeKind::CustomResource, PROTOCOL);
    edge.via.insert(kind.to_owned());
    edge
}

fn borrowed_accounts<'a>(cluster: &Cluster<'a>) -> BTreeSet<(&'a str, &'a str)> {
    let accounts = cluster.rendered.objects.iter().filter_map(|found| {
        let object = &found.object;
        let namespace = namespace_of(object)?;
        match (group_of(object), kind_of(object)) {
            ("kustomize.toolkit.fluxcd.io" | "helm.toolkit.fluxcd.io", _) => {
                Some((namespace, text(object, "/spec/serviceAccountName")?))
            }
            ("postgresql.cnpg.io", "Cluster") => Some((namespace, name_of(object))),
            _ => None,
        }
    });
    accounts.collect()
}

fn rules_of<'a>(cluster: &Cluster<'a>, binding: &Value) -> Option<&'a [Value]> {
    let kind = text(binding, "/roleRef/kind")?;
    let name = text(binding, "/roleRef/name")?;
    let namespace = namespace_of(binding).filter(|_| kind == "Role");
    cluster
        .objects(RBAC, kind)
        .find(|role| name_of(role) == name && namespace_of(role) == namespace)
        .map(|role| items(role, "/rules"))
}

fn rights_of(
    rule: &Value,
    plurals: &Plurals,
    app: &NodeId,
    account: &str,
    binding: &Value,
) -> Vec<Right> {
    let may = |verbs: &[&str]| texts(rule, "/verbs").any(|verb| verbs.contains(&verb));
    let (writes, watches) = (may(&WRITES), may(&WATCHES));
    if !writes && !watches {
        return Vec::new();
    }
    let groups = items(rule, "/apiGroups").iter().filter_map(Value::as_str);
    groups
        .flat_map(|group| {
            texts(rule, "/resources")
                .filter(|resource| !resource.contains('/'))
                .map(move |resource| (group, resource))
        })
        .map(|(group, resource)| Right {
            app: app.clone(),
            account: account.to_owned(),
            group: group.to_owned(),
            kind: plurals.name(group, resource),
            writes,
            watches,
            namespace: namespace_of(binding).map(str::to_owned),
            binding: reference(binding),
        })
        .collect()
}
