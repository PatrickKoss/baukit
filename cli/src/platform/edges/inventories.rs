//! What the apps write in their data inventories about the services they call and are called by.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;

use super::{addresses::Addresses, cluster::Cluster, externals::Externals};
use crate::{
    compliance::inventory::{
        INVENTORY_PATH, Inventory,
        model::{Caller, Category, Destination, RecipientRole, Side, Webhook},
    },
    platform::{
        graph::{
            Answer, Direction, Edge, EdgeKind, Evidence, EvidenceType, ExternalCall, Graph, NodeId,
            NodeKind, Role,
        },
        render::AppFiles,
    },
    policy::{name_of, namespace_of},
};

/// The entry under which `baukit-suite` calls the apps that a user linked.
const SUITE_PEER: &str = "suite-peer";
const HTTPS_PORT: u16 = 443;

struct AppInventory<'a> {
    node: NodeId,
    name: Option<&'a str>,
    /// `<repository>/data-inventory.toml`.
    file: String,
    inventory: &'a Inventory,
    recipients: BTreeMap<&'a str, NodeId>,
}

pub struct Inventories<'a> {
    apps: Vec<AppInventory<'a>>,
    names: BTreeMap<&'a str, NodeId>,
    gaps: BTreeSet<String>,
}

impl<'a> Inventories<'a> {
    pub fn new(cluster: &Cluster<'a>) -> Result<Self> {
        let nodes = nodes_of_repositories(cluster)?;
        let mut found = Self {
            apps: Vec::new(),
            names: BTreeMap::new(),
            gaps: BTreeSet::new(),
        };
        for (repository, files) in &cluster.rendered.apps {
            let nodes = nodes.get(repository.as_str()).cloned().unwrap_or_default();
            found.add_app(repository, files, &nodes);
        }
        let covered: BTreeSet<&NodeId> = found.apps.iter().map(|app| &app.node).collect();
        let missing: BTreeSet<String> = cluster
            .workloads
            .iter()
            .filter(|workload| {
                workload.node.kind() == NodeKind::App && !covered.contains(&workload.node)
            })
            .map(|workload| {
                format!(
                    "{} has no {INVENTORY_PATH} that the map can read, so it shows only what the \
                     manifests say",
                    workload.node
                )
            })
            .collect();
        found.gaps.extend(missing);
        Ok(found)
    }

    fn add_app(&mut self, repository: &'a str, files: &'a AppFiles, nodes: &BTreeSet<NodeId>) {
        let name = files.name.as_deref();
        let node = nodes
            .iter()
            .find(|node| Some(node.name()) == name)
            .or_else(|| nodes.first().filter(|_| nodes.len() == 1));
        if let (Some(name), Some(node)) = (name, node) {
            self.names.insert(name, node.clone());
        }
        let Some(inventory) = &files.inventory else {
            return;
        };
        let short = repository.rsplit('/').next().unwrap_or(repository);
        let Some(node) = node else {
            self.gaps.insert(format!(
                "{INVENTORY_PATH} of {repository} belongs to no single app of the cluster, so the \
                 map leaves it out"
            ));
            return;
        };
        self.apps.push(AppInventory {
            node: node.clone(),
            name,
            file: format!("{short}/{INVENTORY_PATH}"),
            inventory,
            recipients: BTreeMap::new(),
        });
    }

    pub fn all(&self) -> impl Iterator<Item = &'a Inventory> {
        self.apps.iter().map(|app| app.inventory)
    }

    /// Looks up the node of every outside recipient.
    pub fn find_recipients(&mut self, externals: &Externals) -> Result<()> {
        for app in &mut self.apps {
            for (key, destination) in &app.inventory.egress {
                if destination.role == RecipientRole::OwnInfrastructure {
                    continue;
                }
                let id = destination.recipient_id.as_deref();
                if let Some(node) = externals.of_recipient(id, &destination.recipient)? {
                    app.recipients.insert(key, node.id);
                }
            }
        }
        Ok(())
    }

    /// The entry of `app` that declares `recipient`, when there is exactly one.
    pub fn service_of(
        &self,
        app: &NodeId,
        recipient: &NodeId,
        direction: Direction,
    ) -> Option<String> {
        let side = if direction == Direction::Client {
            Side::Client
        } else {
            Side::Server
        };
        let mut entries = self
            .apps
            .iter()
            .filter(|found| found.node == *app)
            .flat_map(|found| {
                found.recipients.iter().filter(|(key, node)| {
                    let entry = found.inventory.egress.get(**key);
                    *node == recipient && entry.is_some_and(|entry| entry.side == side)
                })
            });
        match (entries.next(), entries.next()) {
            (Some((key, _)), None) => Some((*key).to_owned()),
            _ => None,
        }
    }

    pub fn add(
        &self,
        cluster: &Cluster<'_>,
        externals: &Externals,
        addresses: &Addresses,
        graph: &mut Graph,
    ) -> Result<()> {
        for gap in &self.gaps {
            graph.add_gap(gap.as_str());
        }
        for app in &self.apps {
            for (key, destination) in &app.inventory.egress {
                if app.is_itself(&destination.recipient) {
                    continue;
                }
                if destination.callers.contains(&Caller::OutsideChart) {
                    graph.add_gap(format!(
                        "{}: a process outside the chart of the app calls [egress.{key}], and only \
                         the data inventory says so",
                        app.node
                    ));
                }
                if destination.role == RecipientRole::OwnInfrastructure {
                    self.add_own(app, key, destination, cluster, addresses, graph)?;
                } else {
                    add_external(app, key, destination, externals, graph)?;
                }
            }
            for (key, webhook) in &app.inventory.ingress {
                add_webhook(app, key, webhook, cluster, externals, graph)?;
            }
        }
        Ok(())
    }

    /// A call to another app or a platform part. `apps` names it, or else the address that the
    /// entry points to. The text of `recipient` is prose, so nothing is read from it.
    fn add_own(
        &self,
        app: &AppInventory<'_>,
        key: &str,
        destination: &Destination,
        cluster: &Cluster<'_>,
        addresses: &Addresses,
        graph: &mut Graph,
    ) -> Result<()> {
        let mut targets = BTreeSet::new();
        for name in &destination.apps {
            let node = match self.names.get(name.as_str()) {
                Some(node) => Some(node.clone()),
                None => cluster.places.app_named(name)?,
            };
            match node {
                Some(node) => {
                    targets.insert(node);
                }
                None => graph.add_gap(format!(
                    "{}: [egress.{key}] names the app `{name}`, which is not rendered",
                    app.node
                )),
            }
        }
        if destination.apps.is_empty() {
            if let Some(config) = &destination.config {
                targets.extend(addresses.behind(&app.node, config));
            }
            for backend in destination
                .hosts
                .iter()
                .filter_map(|host| cluster.hosts.get(host))
                .flatten()
            {
                targets.insert(backend.callee.node.clone());
            }
            if targets.is_empty() {
                graph.add_gap(format!(
                    "{}: [egress.{key}] names no `apps` and no address that the map knows, so the \
                     map does not say whom it reaches",
                    app.node
                ));
            }
        }
        for target in targets {
            if target == app.node || target.is_external() {
                continue;
            }
            add_stated(app, key, destination, &target, graph)?;
        }
        Ok(())
    }
}

impl AppInventory<'_> {
    fn is_itself(&self, recipient: &str) -> bool {
        recipient.eq_ignore_ascii_case(self.node.name())
            || self
                .name
                .is_some_and(|name| recipient.eq_ignore_ascii_case(name))
    }

    fn evidence(&self, table: &str, key: &str) -> Evidence {
        Evidence {
            kind: EvidenceType::DataInventory,
            object: None,
            file: Some(self.file.clone()),
            detail: Some(format!("[{table}.{key}]")),
        }
    }
}

/// Confirms the calls that the manifests already show, or adds one that they lack.
fn add_stated(
    app: &AppInventory<'_>,
    key: &str,
    destination: &Destination,
    target: &NodeId,
    graph: &mut Graph,
) -> Result<()> {
    let is_event = key == SUITE_PEER;
    let mut edges: Vec<Edge> = graph
        .edges()
        .filter(|edge| edge.from == app.node && edge.to == *target)
        .filter(|edge| match edge.kind {
            EdgeKind::Event => is_event,
            EdgeKind::Http | EdgeKind::Data | EdgeKind::Telemetry => !is_event,
            EdgeKind::CustomResource | EdgeKind::Network => false,
        })
        .cloned()
        .collect();
    if edges.is_empty() {
        let kind = if is_event {
            EdgeKind::Event
        } else {
            EdgeKind::Http
        };
        edges.push(Edge::new(app.node.clone(), target.clone(), kind, "https"));
    }
    for mut edge in edges {
        edge.from_components.extend(components(destination));
        edge.evidence.insert(app.evidence("egress", key));
        graph.add_edge(edge)?;
    }
    Ok(())
}

fn components(destination: &Destination) -> impl Iterator<Item = String> {
    destination
        .callers
        .iter()
        .map(|caller| caller.key().to_owned())
}

fn add_external(
    app: &AppInventory<'_>,
    key: &str,
    destination: &Destination,
    externals: &Externals,
    graph: &mut Graph,
) -> Result<()> {
    let id = destination.recipient_id.as_deref();
    let Some(mut node) = externals.of_recipient(id, &destination.recipient)? else {
        graph.add_gap(format!(
            "{}: the recipient of [egress.{key}] has no name that the map can write",
            app.node
        ));
        return Ok(());
    };
    if node.hosts.is_empty() {
        graph.add_gap(format!(
            "{}: [egress.{key}] has a recipient without `recipient_id` and `hosts`, so the map \
             cannot match it with an address",
            app.node
        ));
    }
    node.roles.insert(match destination.role {
        RecipientRole::Subprocessor => Role::Subprocessor,
        RecipientRole::ThirdParty => Role::ThirdParty,
        RecipientRole::OwnInfrastructure => Role::OwnInfrastructure,
    });
    node.locations.insert(destination.location.clone());
    let mut edge = Edge::new(app.node.clone(), node.id.clone(), EdgeKind::Http, "https");
    edge.port = Some(HTTPS_PORT);
    edge.from_components.extend(components(destination));
    let direction = match destination.side {
        Side::Server => Direction::Outbound,
        Side::Client => Direction::Client,
    };
    edge.external = Some(ExternalCall {
        hosts: destination.hosts.iter().cloned().collect(),
        ..external_call(direction, key, &destination.data)
    });
    edge.evidence.insert(app.evidence("egress", key));
    graph.add_node(node)?;
    graph.add_edge(edge)
}

fn add_webhook(
    app: &AppInventory<'_>,
    key: &str,
    webhook: &Webhook,
    cluster: &Cluster<'_>,
    externals: &Externals,
    graph: &mut Graph,
) -> Result<()> {
    let id = webhook.recipient_id.as_deref();
    let Some(mut node) = externals.of_recipient(id, &webhook.sender)? else {
        graph.add_gap(format!(
            "{}: the sender of [ingress.{key}] has no name that the map can write",
            app.node
        ));
        return Ok(());
    };
    node.locations.insert(webhook.location.clone());
    let mut edge = Edge::new(node.id.clone(), app.node.clone(), EdgeKind::Http, "https");
    let proxies = cluster
        .hosts
        .values()
        .flatten()
        .filter(|backend| backend.callee.node == app.node)
        .filter_map(|backend| backend.proxy.as_ref());
    edge.via.extend(proxies.map(ToString::to_string));
    edge.external = Some(external_call(Direction::Inbound, key, &webhook.data));
    edge.evidence.insert(app.evidence("ingress", key));
    graph.add_node(node)?;
    graph.add_edge(edge)
}

/// The data classes of the call, when one of them describes a person.
fn external_call(direction: Direction, key: &str, data: &[Category]) -> ExternalCall {
    let is_personal = data.iter().any(|category| category.always_personal());
    let classes = data.iter().map(|category| category.label().to_owned());
    ExternalCall {
        direction,
        service: Some(key.to_owned()),
        hosts: BTreeSet::new(),
        personal_data: if is_personal { Answer::Yes } else { Answer::No },
        data: if is_personal {
            classes.collect()
        } else {
            BTreeSet::new()
        },
        active: Answer::Unknown,
    }
}

fn nodes_of_repositories<'a>(cluster: &Cluster<'a>) -> Result<BTreeMap<&'a str, BTreeSet<NodeId>>> {
    let mut found: BTreeMap<&str, BTreeSet<NodeId>> = BTreeMap::new();
    for rendered in &cluster.rendered.objects {
        let (Some(repository), Some(namespace)) = (
            rendered.origin.repository.as_deref(),
            namespace_of(&rendered.object),
        ) else {
            continue;
        };
        let node = cluster
            .places
            .node(namespace, &[name_of(&rendered.object)])?;
        if node.kind() == NodeKind::App {
            found.entry(repository).or_default().insert(node);
        }
    }
    Ok(found)
}
