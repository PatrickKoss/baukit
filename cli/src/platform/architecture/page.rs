//! `docs/platform-architecture.md`: the pictures, tables and gaps of one map.

use std::collections::{BTreeMap, BTreeSet};

use super::{
    JSON_PATH, OBSERVED_PATH,
    drawing::{Drawing, REPORTED, is_from_client, is_only_reported, name},
};
use crate::platform::{
    edges::{KindRole, MAP_CONFIG_PATH, MapConfig},
    graph::{Answer, Direction, Edge, EdgeKind, EvidenceType, Graph, Level, NodeId, NodeKind},
    lock::LOCK_FILE,
};

/// From this many apps on, a node is popular: an app stands out, and a vendor moves from the picture
/// into a sentence.
const POPULAR_FROM: usize = 5;
const NOTHING: &str = "None.\n";

/// What no render can know, whatever the platform.
const LIMITS: [&str; 9] = [
    "An address that exists only in a Secret. The map drops every value of a Secret, so it shows neither \
     the peer nor that one is missing.",
    "A call to a service that neither an address in the configuration nor a data inventory names.",
    "A call that a browser or a phone makes, unless an inventory or a list of origins names it.",
    "A CI job or a controller that writes to Git.",
    "Traffic as such. Without an agent that records network flows, a call that no app counts stays unseen.",
    "Objects that somebody applied by hand or that a controller made in the cluster.",
    "Charts by digest from a registry inside the cluster.",
    "`HelmRelease` objects with `targetPath`, `valuesFiles`, a range as version or values from a Secret, and \
     sources of the kinds Bucket, HelmChart and OCIRepository with manifests. Each one that this \
     platform has is listed below with its file.",
    "Who asks for an object of the GitOps repository that belongs to the whole cluster, such as a \
     `ClusterIssuer`. It has no owner, so it gives no arrow and no line below.",
];

/// A picture and the name of its file in an export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub name: String,
    /// The Mermaid block with its fence.
    pub mermaid: String,
}

/// The page and the pictures in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub text: String,
    pub pictures: Vec<Picture>,
}

struct Writer<'a> {
    graph: &'a Graph,
    config: &'a MapConfig,
    page: Page,
}

/// Writes the page of a merged graph.
#[must_use]
pub fn page(graph: &Graph, config: &MapConfig) -> Page {
    let mut writer = Writer {
        graph,
        config,
        page: Page {
            text: String::new(),
            pictures: Vec::new(),
        },
    };
    writer.head();
    writer.apps();
    writer.external_services();
    writer.requests();
    writer.each_app();
    writer.shared_services();
    writer.open_paths();
    writer.gaps();
    writer.page
}

/// Whether an edge is a call that the files state or somebody saw.
fn is_call(edge: &Edge) -> bool {
    let is_off = edge
        .external
        .as_ref()
        .is_some_and(|call| call.active == Answer::No);
    edge.kind != EdgeKind::CustomResource && edge.level() != Level::Allowed && !is_off
}

fn is_between_apps(edge: &Edge) -> bool {
    edge.from.kind() == NodeKind::App && edge.to.kind() == NodeKind::App
}

/// The apps on the other end of every node.
fn apps_by_node<'a>(
    pairs: impl IntoIterator<Item = (&'a NodeId, &'a NodeId)>,
) -> BTreeMap<NodeId, BTreeSet<NodeId>> {
    let mut apps: BTreeMap<NodeId, BTreeSet<NodeId>> = BTreeMap::new();
    for (node, app) in pairs {
        if app.kind() == NodeKind::App {
            apps.entry(node.clone()).or_default().insert(app.clone());
        }
    }
    apps
}

fn is_popular(apps: &BTreeSet<NodeId>) -> bool {
    apps.len() >= POPULAR_FROM
}

/// Whether the edge only reads metrics, which happens for nearly every part.
fn is_scrape(edge: &Edge) -> bool {
    edge.evidence
        .iter()
        .all(|evidence| evidence.kind == EvidenceType::Monitor)
}

/// The external end and the other end.
fn external_ends(edge: &Edge) -> (&NodeId, &NodeId) {
    if edge.from.is_external() {
        (&edge.from, &edge.to)
    } else {
        (&edge.to, &edge.from)
    }
}

impl Writer<'_> {
    fn line(&mut self, text: &str) {
        self.page.text.push_str(text);
        self.page.text.push('\n');
    }

    /// A paragraph with an empty line after it.
    fn paragraph(&mut self, text: &str) {
        self.line(text);
        self.line("");
    }

    fn heading(&mut self, text: &str) {
        self.paragraph(&format!("## {text}"));
    }

    fn draw(&mut self, file: &str, drawing: &Drawing) {
        let mermaid = drawing.mermaid(self.graph);
        self.line(&mermaid);
        self.page.pictures.push(Picture {
            name: file.to_owned(),
            mermaid,
        });
    }

    fn table(&mut self, columns: &[&str], rows: &BTreeSet<Vec<String>>) {
        if rows.is_empty() {
            self.line(NOTHING);
            return;
        }
        self.line(&format!("| {} |", columns.join(" | ")));
        self.line(&format!("|{}", " --- |".repeat(columns.len())));
        for row in rows {
            let cells: Vec<String> = row.iter().map(|cell| cell.replace('|', "\\|")).collect();
            self.line(&format!("| {} |", cells.join(" | ")));
        }
        self.line("");
    }

    fn name(&self, id: &NodeId) -> String {
        name(self.graph, id)
    }

    fn names<'a>(&self, ids: impl IntoIterator<Item = &'a NodeId>) -> String {
        joined(ids.into_iter().map(|id| self.name(id)))
    }

    fn head(&mut self) {
        self.line(
            "<!-- Generated by `baukit platform architecture --write`. Do not edit: change the \
             manifests and run it again. `--check` fails when this file is stale. -->",
        );
        self.paragraph("# Platform architecture");
        let scope = self.graph.scope();
        self.paragraph(&format!(
            "Who calls whom on the cluster `{scope}`, read from the manifests in this repository and \
             from the repository of each app at the commit in `{LOCK_FILE}`. `{JSON_PATH}` holds every \
             arrow with the object that proves it. This page names apps and vendors, so keep it in a \
             private repository."
        ));
        self.heading("How to read the pictures");
        self.line("- A solid arrow is a call that was seen in traffic.");
        self.line("- A dotted arrow is a call that a file declares and nobody saw.");
        self.line("- A dashed grey arrow is a network flow that no file explains.");
        self.line(&format!(
            "- An arrow with the text \"{REPORTED}\" was seen in a trace, and only the calling pod says \
             whom it called. A pod can invent a host. Without a declaration the arrow is dashed grey."
        ));
        self.line(
            "- A dashed black arrow, in the picture of requests, goes through a Kubernetes object: the \
             app writes the object and the platform part acts on it.",
        );
        self.line("- An arrow without a text is an HTTP call from a server.");
        self.line("- Names in one box have the same arrows.");
        self.paragraph(
            "- Blue is an app, dark blue one that five or more apps call. Orange is an external service, \
             grey a platform part.",
        );
        let is_observed = self
            .graph
            .edges()
            .any(|edge| edge.has_level(Level::Observed));
        if !is_observed {
            self.paragraph(&format!(
                "Nothing was observed: this repository has no `{OBSERVED_PATH}` with traffic. So no arrow \
                 is solid, and a dotted arrow says nothing about whether the call happens."
            ));
        }
    }

    fn apps(&mut self) {
        let graph = self.graph;
        self.heading("Apps and the apps they call");
        let calls: Vec<&Edge> = graph
            .edges()
            .filter(|edge| is_call(edge) && is_between_apps(edge))
            .collect();
        let mut popular = apps_by_node(calls.iter().map(|edge| (&edge.to, &edge.from)));
        popular.retain(|_, callers| is_popular(callers));
        for (app, callers) in &popular {
            self.paragraph(&format!("{} apps call {}.", callers.len(), self.name(app)));
        }
        let drawing = Drawing::of(calls.iter().copied()).highlight(popular.into_keys());
        if drawing.is_empty() {
            self.paragraph("No app calls another one.");
        } else {
            self.draw("apps", &drawing);
        }
        let connected: BTreeSet<&NodeId> = calls
            .iter()
            .flat_map(|edge| [&edge.from, &edge.to])
            .collect();
        let alone: Vec<&NodeId> = apps_of(graph)
            .filter(|app| !connected.contains(app))
            .collect();
        if !alone.is_empty() && !drawing.is_empty() {
            self.paragraph(&format!(
                "Without a call to or from another app: {}.",
                self.names(alone)
            ));
        }
    }

    fn external_services(&mut self) {
        let graph = self.graph;
        self.heading("External services");
        let external: Vec<&Edge> = graph
            .edges()
            .filter(|edge| edge.external.is_some())
            .collect();
        let calls: Vec<&Edge> = external
            .iter()
            .copied()
            .filter(|edge| is_call(edge))
            .collect();
        let users = apps_by_node(calls.iter().map(|edge| external_ends(edge)));
        for (vendor, apps) in users.iter().filter(|(_, apps)| is_popular(apps)) {
            self.paragraph(&format!(
                "{} apps use {}, which the picture leaves out: {}.",
                apps.len(),
                self.name(vendor),
                self.names(apps)
            ));
        }
        let shared = calls.iter().copied().filter(|edge| {
            let (vendor, user) = external_ends(edge);
            let apps = users.get(vendor);
            user.kind() == NodeKind::App
                && apps.is_some_and(|apps| apps.len() > 1 && !is_popular(apps))
        });
        let shared = Drawing::of(shared);
        if !shared.is_empty() {
            self.paragraph("Used by more than one app:");
            self.draw("external", &shared);
        }
        let single = users.values().filter(|apps| apps.len() == 1).count();
        if single > 0 {
            self.paragraph(&format!(
                "Services with a single app as user: {single}. The picture of that app below shows \
                 them, and the table names them."
            ));
        }
        let of_platform = calls
            .iter()
            .copied()
            .filter(|edge| external_ends(edge).1.kind() != NodeKind::App);
        let of_platform = Drawing::of(of_platform);
        if !of_platform.is_empty() {
            self.paragraph("Used by parts of the platform:");
            self.draw("external-platform", &of_platform);
        }
        let mut rows: BTreeMap<Vec<String>, BTreeSet<String>> = BTreeMap::new();
        for edge in external {
            let row = self.external_row(edge);
            let owners: Vec<&NodeId> = if edge.on_behalf_of.is_empty() {
                vec![external_ends(edge).1]
            } else {
                edge.on_behalf_of.iter().collect()
            };
            let owners = owners.into_iter().map(|owner| self.name(owner));
            rows.entry(row).or_default().extend(owners);
        }
        let rows = rows
            .into_iter()
            .map(|(mut row, owners)| {
                row.push(joined(owners));
                row
            })
            .collect();
        self.table(
            &[
                "Service",
                "Called by",
                "What",
                "Personal data",
                "Location",
                "State",
                "For",
            ],
            &rows,
        );
    }

    fn external_row(&self, edge: &Edge) -> Vec<String> {
        let (vendor, _) = external_ends(edge);
        let node = self.graph.nodes().find(|node| node.id == *vendor);
        let locations = node.map(|node| joined(node.locations.iter().cloned()));
        let Some(call) = &edge.external else {
            return Vec::new();
        };
        let caller = match call.direction {
            Direction::Outbound if edge.on_behalf_of.is_empty() => "its own server".to_owned(),
            Direction::Outbound => self.name(&edge.from),
            Direction::Client => "the browser or phone".to_owned(),
            Direction::Inbound => "the service, as a webhook".to_owned(),
        };
        let personal_data = match call.personal_data {
            Answer::Yes if call.data.is_empty() => "yes".to_owned(),
            Answer::Yes => joined(call.data.iter().cloned()),
            Answer::No => "no".to_owned(),
            Answer::Unknown => "not stated".to_owned(),
        };
        let state = match call.active {
            _ if is_only_reported(edge) => REPORTED,
            Answer::Yes => "on",
            Answer::No => "off here",
            Answer::Unknown => "not stated",
        };
        vec![
            self.name(vendor),
            caller,
            call.service.clone().unwrap_or_default(),
            personal_data,
            locations.unwrap_or_default(),
            state.to_owned(),
        ]
    }

    fn role(&self, edge: &Edge) -> Option<KindRole> {
        let kind = edge.via.first()?;
        self.config.kinds.get(kind).map(|known| known.role)
    }

    fn requests(&mut self) {
        let graph = self.graph;
        self.heading("What is asked of the platform through objects");
        self.paragraph(
            "The picture shows what apps ask for. Flux applies every object, so the picture leaves it \
             out.",
        );
        let resources: Vec<&Edge> = graph
            .edges()
            .filter(|edge| edge.kind == EdgeKind::CustomResource)
            .collect();
        let is_stated = |edge: &&&Edge| edge.level() != Level::Allowed;
        let (of_apps, of_platform): (Vec<&Edge>, Vec<&Edge>) = resources
            .iter()
            .filter(is_stated)
            .filter(|edge| self.role(edge) == Some(KindRole::Request))
            .partition(|edge| edge.from.kind() == NodeKind::App);
        if of_apps.is_empty() {
            self.paragraph("No app asks for anything through an object.");
        } else {
            self.draw("requests", &Drawing::of(of_apps));
        }
        let of_platform = of_platform
            .iter()
            .map(|edge| (vec![resource_of(edge), self.name(&edge.to)], edge));
        let rows = self.by_caller(of_platform);
        self.paragraph("### Asked by parts of the platform");
        self.table(&["Kind", "Acted on by", "Objects of"], &rows);

        let others = resources.iter().filter(is_stated).filter_map(|edge| {
            let purpose = match self.role(edge) {
                Some(KindRole::Request) => return None,
                Some(KindRole::Delivery) => "delivery",
                Some(KindRole::Platform) => "set-up of the platform",
                None => "watched by the account of an app",
            };
            Some((
                vec![resource_of(edge), self.name(&edge.to), purpose.to_owned()],
                edge,
            ))
        });
        let rows = self.by_caller(others);
        self.paragraph("### Delivery and set-up");
        self.table(&["Kind", "Acted on by", "Purpose", "Objects of"], &rows);

        let rights = resources
            .iter()
            .filter(|edge| edge.level() == Level::Allowed)
            .map(|edge| (vec![resource_of(edge), self.name(&edge.to)], edge));
        let rows = self.by_caller(rights);
        self.paragraph("### Rights without an object");
        self.paragraph(
            "The account of the app may write or watch these kinds. No file says that it does.",
        );
        self.table(&["Kind", "Acted on by", "Accounts of"], &rows);
    }

    /// Rows that differ only in the caller become one, with all callers in the last cell.
    fn by_caller<'a>(
        &self,
        rows: impl IntoIterator<Item = (Vec<String>, &'a &'a Edge)>,
    ) -> BTreeSet<Vec<String>> {
        let mut callers: BTreeMap<Vec<String>, BTreeSet<&NodeId>> = BTreeMap::new();
        for (row, edge) in rows {
            callers.entry(row).or_default().insert(&edge.from);
        }
        callers
            .into_iter()
            .map(|(mut row, callers)| {
                row.push(self.names(callers));
                row
            })
            .collect()
    }

    fn each_app(&mut self) {
        let graph = self.graph;
        self.heading("Each app with its neighbours");
        self.paragraph(
            "Requests through objects and telemetry are left out, because they are nearly the same for \
             every app.",
        );
        for app in apps_of(graph) {
            let own = graph.edges().filter(|edge| {
                is_call(edge)
                    && edge.kind != EdgeKind::Telemetry
                    && (edge.from == *app || edge.to == *app)
            });
            let drawing = Drawing::of(own);
            self.paragraph(&format!("### {}", self.name(app)));
            if drawing.is_empty() {
                self.paragraph("No declared call.");
            } else {
                self.draw(&format!("app-{}", app.name()), &drawing);
            }
        }
    }

    fn shared_services(&mut self) {
        let graph = self.graph;
        self.heading("Shared services");
        let (scrapes, inside): (Vec<&Edge>, Vec<&Edge>) = graph
            .edges()
            .filter(|edge| is_call(edge) && edge.external.is_none() && !is_between_apps(edge))
            .partition(|edge| is_scrape(edge));
        let services = inside
            .iter()
            .filter(|edge| edge.to.kind() == NodeKind::Platform)
            .map(|edge| (vec![self.name(&edge.to), protocol_of(edge)], edge));
        let rows = self.by_caller(services);
        self.table(&["Service", "Protocol", "Used by"], &rows);
        self.paragraph("### Calls from the platform to apps");
        let mut called: BTreeMap<Vec<String>, BTreeSet<&NodeId>> = BTreeMap::new();
        for edge in inside.iter().filter(|edge| edge.to.kind() == NodeKind::App) {
            let row = vec![self.name(&edge.from), edge.protocol.clone()];
            called.entry(row).or_default().insert(&edge.to);
        }
        let rows = called
            .into_iter()
            .map(|(mut row, apps)| {
                row.push(self.names(apps));
                row
            })
            .collect();
        self.table(&["From", "Protocol", "To"], &rows);
        let mut read: BTreeMap<&NodeId, BTreeSet<&NodeId>> = BTreeMap::new();
        for edge in scrapes {
            read.entry(&edge.from).or_default().insert(&edge.to);
        }
        for (reader, sources) in read {
            let text = format!(
                "{} reads the metrics of {}.",
                self.name(reader),
                self.names(sources)
            );
            self.paragraph(&text);
        }
    }

    fn open_paths(&mut self) {
        let graph = self.graph;
        self.heading("Open network paths without a known use");
        self.paragraph(
            "A network policy opens each of these, and no file says that somebody calls. Either the \
             policy is wider than it has to be, or a call is missing in the map.",
        );
        let used: BTreeSet<(&NodeId, &NodeId)> = graph
            .edges()
            .filter(|edge| edge.level() != Level::Allowed)
            .filter(|edge| edge.kind != EdgeKind::CustomResource)
            .map(|edge| (&edge.from, &edge.to))
            .collect();
        let mut ports: BTreeMap<(&NodeId, &NodeId), BTreeSet<u16>> = BTreeMap::new();
        for edge in graph
            .edges()
            .filter(|edge| edge.kind == EdgeKind::Network && edge.level() == Level::Allowed)
            .filter(|edge| !used.contains(&(&edge.from, &edge.to)))
        {
            let ends = (&edge.from, &edge.to);
            ports.entry(ends).or_default().extend(edge.port);
        }
        let mut callers: BTreeMap<Vec<String>, BTreeSet<&NodeId>> = BTreeMap::new();
        for ((from, to), ports) in ports {
            let ports = joined(ports.iter().map(ToString::to_string));
            let row = vec![self.name(to), ports];
            callers.entry(row).or_default().insert(from);
        }
        let rows = callers
            .into_iter()
            .map(|(mut row, callers)| {
                row.push(self.names(callers));
                row
            })
            .collect();
        self.table(&["To", "Ports", "Open for"], &rows);
    }

    fn gaps(&mut self) {
        let graph = self.graph;
        self.heading("Gaps");
        self.paragraph("The map of no platform shows these:");
        for limit in LIMITS {
            self.line(&format!("- {limit}"));
        }
        self.line("");
        let mut found = graph.gaps().peekable();
        if found.peek().is_none() {
            self.line("This platform has no other gap.");
            return;
        }
        self.paragraph(&format!(
            "The map of this platform also lacks these. `{MAP_CONFIG_PATH}` can close some of them."
        ));
        for gap in found {
            self.line(&format!("- {gap}"));
        }
    }
}

fn apps_of(graph: &Graph) -> impl Iterator<Item = &NodeId> {
    graph
        .nodes()
        .map(|node| &node.id)
        .filter(|id| id.kind() == NodeKind::App)
}

fn joined(texts: impl IntoIterator<Item = String>) -> String {
    texts.into_iter().collect::<Vec<_>>().join(", ")
}

fn resource_of(edge: &Edge) -> String {
    edge.via.first().cloned().unwrap_or_default()
}

fn protocol_of(edge: &Edge) -> String {
    let protocol = match edge.port {
        Some(port) => format!("{} on port {port}", edge.protocol),
        None => edge.protocol.clone(),
    };
    if is_from_client(edge) {
        format!("{protocol}, from the browser")
    } else {
        protocol
    }
}
