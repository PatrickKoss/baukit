//! Finds the addresses in the configuration of every workload and the node each one leads to.

mod settings;

use std::{
    collections::{BTreeMap, BTreeSet},
    net::Ipv4Addr,
};

use anyhow::{Context, Result};
use regex::{Captures, Regex};

use super::{
    calls::protocol_of,
    cluster::{Cluster, PortName},
    config::MapConfig,
    externals::Externals,
    inventories::Inventories,
    workloads::Workload,
};
use crate::platform::graph::{
    Answer, Direction, Edge, EdgeKind, Evidence, EvidenceType, ExternalCall, Graph, NodeId,
};
use settings::{Setting, settings_of};

/// The component of the static web app. What its config names, the browser calls.
const WEB: &str = "web";
const HTTPS_PORT: u16 = 443;
const HTTP_PORT: u16 = 80;
/// Text such as `config.yaml` looks like a host, so an address outside the cluster counts only with
/// one of these.
const EXTERNAL_SCHEMES: [&str; 15] = [
    "amqp",
    "amqps",
    "grpc",
    "grpcs",
    "http",
    "https",
    "nats",
    "postgres",
    "postgresql",
    "redis",
    "rediss",
    "smtp",
    "smtps",
    "ws",
    "wss",
];

/// Words in the name of a variable whose address nobody calls: a list of callers or a way back.
const NEVER_CALLED: [&[&str]; 11] = [
    &["ALLOWED", "HOST"],
    &["ALLOWED", "HOSTS"],
    &["AUTHORIZED", "PARTIES"],
    &["CORS"],
    &["DESCRIPTION"],
    &["ORIGIN"],
    &["ORIGINS"],
    &["REDIRECT"],
    &["REDIRECTS"],
    &["RUNBOOK"],
    &["SCHEMA"],
];
/// Words in the name of a variable that holds a public address only to compare or to show it.
const ONLY_NAMED: [&[&str]; 7] = [
    &["IMAGE"],
    &["PUBLIC"],
    &["PRODUCT", "URLS"],
    &["RESOURCE", "URL"],
    &["ROOT", "URL"],
    &["VIEW", "BASE"],
    &["WEB", "URL"],
];
const ISSUERS: [&str; 2] = ["ISSUER", "ISSUERS"];

/// Which variable of an app led to which node.
#[derive(Default)]
pub struct Addresses {
    found: BTreeMap<(NodeId, String), BTreeSet<NodeId>>,
}

impl Addresses {
    /// The nodes behind a config key such as `flags.ofrep_url`, which an app reads from a variable
    /// such as `ORDERS__FLAGS__OFREP_URL`.
    pub fn behind(&self, app: &NodeId, key: &str) -> BTreeSet<NodeId> {
        let key = key.replace('.', "__").to_uppercase();
        self.found
            .iter()
            .filter(|((node, name), _)| {
                let name = name.replace('.', "__").to_uppercase();
                node == app
                    && name
                        .strip_suffix(key.as_str())
                        .is_some_and(|rest| rest.is_empty() || rest.ends_with("__"))
            })
            .flat_map(|(_, targets)| targets.iter().cloned())
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reading {
    Call,
    /// The browser may call it.
    BrowserOrigin,
    NoCall,
}

/// Whether the owner of the variable `name` calls the address in it.
fn reading(name: &str, is_web: bool, is_public: bool, config: &MapConfig) -> Reading {
    if config.not_a_call.contains(name) {
        return Reading::NoCall;
    }
    let words = words(name);
    let has = |phrases: &[&[&str]]| {
        phrases.iter().any(|phrase| {
            words
                .windows(phrase.len())
                .any(|window| window.iter().map(String::as_str).eq(phrase.iter().copied()))
        })
    };
    let is_origin = has(&[&["ORIGIN"], &["ORIGINS"]]);
    if is_web && is_origin && !has(&[&["CORS"], &["REDIRECT"]]) {
        return Reading::BrowserOrigin;
    }
    let is_issuer = words
        .last()
        .is_some_and(|word| ISSUERS.contains(&word.as_str()));
    let only_named = is_public && (has(&ONLY_NAMED) || (is_issuer && !is_web));
    if has(&NEVER_CALLED) || only_named {
        Reading::NoCall
    } else {
        Reading::Call
    }
}

/// The words of `ORDERS__HUB_URL`, `hub.webUrl` or `hub-url`, in upper case.
fn words(name: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut after_lower = false;
    for character in name.chars() {
        if !character.is_ascii_alphanumeric() || (after_lower && character.is_ascii_uppercase()) {
            words.push(String::new());
        }
        if let Some(word) = words.last_mut()
            && character.is_ascii_alphanumeric()
        {
            word.push(character.to_ascii_uppercase());
        }
        after_lower = character.is_ascii_lowercase() || character.is_ascii_digit();
    }
    words.retain(|word| !word.is_empty());
    words
}

struct Address {
    scheme: Option<String>,
    host: String,
    port: Option<u16>,
}

impl Address {
    fn of(found: &Captures<'_>) -> Option<Self> {
        let part = |name| found.name(name).map(|part| part.as_str().to_lowercase());
        let host = part("host")?;
        let is_own_pod = host == "localhost"
            || host
                .parse::<Ipv4Addr>()
                .is_ok_and(|address| address.is_loopback() || address.is_unspecified());
        (!is_own_pod).then(|| Self {
            scheme: part("scheme"),
            host,
            port: part("port").and_then(|port| port.parse().ok()),
        })
    }

    /// The Service and its namespace, when the host is a name inside the cluster.
    fn service<'a>(&'a self, own: &'a str, cluster: &Cluster<'_>) -> Option<(&'a str, &'a str)> {
        let mut parts = self.host.split('.');
        let name = parts.next()?;
        match (parts.next(), parts.next()) {
            (None, _) => {
                let key = (own.to_owned(), name.to_owned());
                (self.scheme.is_some() && cluster.services.contains_key(&key))
                    .then_some((own, name))
            }
            (Some(namespace), None) => cluster
                .places
                .is_rendered(namespace)
                .then_some((namespace, name)),
            (Some(namespace), Some("svc")) => Some((namespace, name)),
            _ => None,
        }
    }

    /// The port of the address, or the one that its scheme stands for on the web.
    fn known_port(&self) -> Option<u16> {
        self.port.or(match self.scheme.as_deref()? {
            "https" | "wss" | "grpcs" => Some(HTTPS_PORT),
            "http" | "ws" | "grpc" => Some(HTTP_PORT),
            _ => None,
        })
    }
}

struct Reader<'a> {
    cluster: &'a Cluster<'a>,
    externals: &'a Externals,
    inventories: &'a Inventories<'a>,
    config: &'a MapConfig,
    graph: &'a mut Graph,
    addresses: Addresses,
    ignored: BTreeMap<NodeId, BTreeSet<String>>,
}

/// Adds an edge for every address that a workload calls, and returns where each variable leads.
pub fn add(
    cluster: &Cluster<'_>,
    externals: &Externals,
    inventories: &Inventories<'_>,
    config: &MapConfig,
    graph: &mut Graph,
) -> Result<Addresses> {
    let pattern = Regex::new(concat!(
        r#"(?i)(?:(?P<scheme>[a-z][a-z0-9+.-]*)://(?:[^/@\s"',]*@)?)?"#,
        r#"(?P<host>[a-z0-9](?:[a-z0-9.-]*[a-z0-9])?)(?::(?P<port>\d{1,5}))?(?:[/?][^\s"',]*)?"#,
    ))
    .context("compiling the pattern of an address")?;
    let mut reader = Reader {
        cluster,
        externals,
        inventories,
        config,
        graph,
        addresses: Addresses::default(),
        ignored: BTreeMap::new(),
    };
    for workload in &cluster.workloads {
        for setting in settings_of(cluster, workload) {
            for found in pattern.captures_iter(&setting.value) {
                if let Some(address) = Address::of(&found) {
                    reader.follow(workload, &setting, &address)?;
                }
            }
        }
    }
    for (node, names) in reader.ignored {
        let names: Vec<String> = names.into_iter().collect();
        reader.graph.add_gap(format!(
            "{node} holds addresses of others that the map reads as no call: {}",
            names.join(", ")
        ));
    }
    Ok(reader.addresses)
}

impl Reader<'_> {
    fn follow(&mut self, workload: &Workload, setting: &Setting, address: &Address) -> Result<()> {
        if let Some((namespace, name)) = address.service(&workload.namespace, self.cluster) {
            return match self.cluster.external_name(namespace, name) {
                Some(target) => self.follow_alias(workload, setting, address, target),
                None => self.follow_service(workload, setting, address, namespace, name),
            };
        }
        if self.cluster.hosts.contains_key(&address.host) {
            return self.follow_route(workload, setting, address);
        }
        let is_external = address.host.contains('.')
            && address
                .scheme
                .as_deref()
                .is_some_and(|scheme| EXTERNAL_SCHEMES.contains(&scheme));
        if is_external && address.host.parse::<Ipv4Addr>().is_ok() {
            self.graph.add_gap(format!(
                "{} holds an IP address in {}, so the map does not say whom it calls",
                workload.node, setting.name
            ));
        } else if is_external {
            self.follow_external(workload, setting, address)?;
        }
        Ok(())
    }

    /// Follows a call to a Service of type `ExternalName`, which only stands for the host `target`.
    fn follow_alias(
        &mut self,
        workload: &Workload,
        setting: &Setting,
        address: &Address,
        target: &str,
    ) -> Result<()> {
        let host = target.trim_end_matches('.').to_lowercase();
        let address = Address {
            scheme: address.scheme.clone(),
            host,
            port: address.port,
        };
        if self.cluster.hosts.contains_key(&address.host) {
            return self.follow_route(workload, setting, &address);
        }
        let service = address.service(&workload.namespace, self.cluster);
        if let Some((namespace, name)) = service
            && self.cluster.external_name(namespace, name).is_none()
        {
            return self.follow_service(workload, setting, &address, namespace, name);
        }
        let is_name = address.host.contains('.') && address.host.parse::<Ipv4Addr>().is_err();
        if service.is_none() && is_name {
            return self.follow_external(workload, setting, &address);
        }
        self.graph.add_gap(format!(
            "{} calls {target} through a Service of type ExternalName, and the map does not say \
             who answers there",
            workload.node
        ));
        Ok(())
    }

    fn follow_service(
        &mut self,
        workload: &Workload,
        setting: &Setting,
        address: &Address,
        namespace: &str,
        name: &str,
    ) -> Result<()> {
        if self.reading(workload, setting, false) == Reading::NoCall {
            return Ok(());
        }
        let port = address.known_port().map(PortName::Number);
        let callee = self.cluster.callee(namespace, name, port.as_ref())?;
        if callee
            .as_ref()
            .is_some_and(|callee| callee.node == workload.node)
        {
            return Ok(());
        }
        if callee.as_ref().is_none_or(|callee| !callee.is_rendered) {
            self.graph.add_gap(format!(
                "{} calls the Service {namespace}/{name} by {}, and it is not rendered",
                workload.node, setting.name
            ));
        }
        let Some(callee) = callee else {
            return Ok(());
        };
        let (kind, protocol) = protocol_of(
            callee.port.or(address.port),
            address.scheme.as_deref(),
            &setting.name,
        );
        let mut edge = call(workload, &callee.node, kind, &protocol, setting, false);
        edge.port = callee.port;
        edge.to_components.extend(callee.component);
        self.keep(workload, setting, &callee.node);
        self.graph.add_edge(edge)
    }

    fn follow_route(
        &mut self,
        workload: &Workload,
        setting: &Setting,
        address: &Address,
    ) -> Result<()> {
        let Some(backends) = self.cluster.hosts.get(&address.host) else {
            return Ok(());
        };
        let nodes: BTreeSet<&NodeId> = backends.iter().map(|found| &found.callee.node).collect();
        if nodes.contains(&workload.node) {
            return Ok(());
        }
        let reading = self.reading(workload, setting, true);
        if reading == Reading::NoCall {
            self.ignore(workload, setting);
            return Ok(());
        }
        let mut nodes = nodes.into_iter();
        let (Some(node), None) = (nodes.next(), nodes.next()) else {
            self.graph.add_gap(format!(
                "several nodes answer under {}, so the map does not say which one {} calls",
                address.host, workload.node
            ));
            return Ok(());
        };
        let scheme = address.scheme.as_deref().unwrap_or("https");
        let (kind, protocol) = protocol_of(None, Some(scheme), &setting.name);
        let is_origin = reading == Reading::BrowserOrigin;
        let mut edge = call(workload, node, kind, &protocol, setting, is_origin);
        for backend in backends {
            edge.to_components.extend(backend.callee.component.clone());
            let proxy = backend.proxy.iter().map(ToString::to_string);
            edge.via.extend(proxy);
        }
        self.keep(workload, setting, node);
        self.graph.add_edge(edge)
    }

    fn follow_external(
        &mut self,
        workload: &Workload,
        setting: &Setting,
        address: &Address,
    ) -> Result<()> {
        let reading = self.reading(workload, setting, true);
        if reading == Reading::NoCall {
            self.ignore(workload, setting);
            return Ok(());
        }
        if self.cluster.has_gateway_for(&address.host) {
            self.graph.add_gap(format!(
                "{} calls {} by {}, which a Gateway serves and no rendered route owns",
                workload.node, address.host, setting.name
            ));
            return Ok(());
        }
        let node = self.externals.of_host(&address.host)?;
        let id = node.id.clone();
        self.graph.add_node(node)?;
        let direction = if workload.component == WEB {
            Direction::Client
        } else {
            Direction::Outbound
        };
        let scheme = address.scheme.as_deref();
        let (kind, protocol) = protocol_of(address.port, scheme, &setting.name);
        let is_origin = reading == Reading::BrowserOrigin;
        let mut edge = call(workload, &id, kind, &protocol, setting, is_origin);
        edge.port = address.known_port();
        edge.external = Some(ExternalCall {
            direction,
            service: self.inventories.service_of(&workload.node, &id, direction),
            hosts: BTreeSet::from([address.host.clone()]),
            personal_data: Answer::Unknown,
            data: BTreeSet::new(),
            active: Answer::Unknown,
        });
        self.keep(workload, setting, &id);
        self.graph.add_edge(edge)
    }

    fn reading(&self, workload: &Workload, setting: &Setting, is_public: bool) -> Reading {
        let is_web = workload.component == WEB;
        reading(&setting.name, is_web, is_public, self.config)
    }

    fn ignore(&mut self, workload: &Workload, setting: &Setting) {
        self.ignored
            .entry(workload.node.clone())
            .or_default()
            .insert(setting.name.clone());
    }

    fn keep(&mut self, workload: &Workload, setting: &Setting, target: &NodeId) {
        self.addresses
            .found
            .entry((workload.node.clone(), setting.name.clone()))
            .or_default()
            .insert(target.clone());
    }
}

fn call(
    workload: &Workload,
    to: &NodeId,
    kind: EdgeKind,
    protocol: &str,
    setting: &Setting,
    is_origin: bool,
) -> Edge {
    let mut edge = Edge::new(workload.node.clone(), to.clone(), kind, protocol);
    edge.from_components.insert(workload.component.clone());
    let kind = if is_origin {
        EvidenceType::BrowserOrigin
    } else {
        EvidenceType::Address
    };
    let own = workload.evidence(kind, &setting.name);
    edge.evidence.insert(match &setting.config_map {
        Some(name) => Evidence {
            object: Some(format!("ConfigMap/{}/{name}", workload.namespace)),
            file: None,
            ..own
        },
        None => own,
    });
    edge
}

#[cfg(test)]
mod tests {
    use anyhow::Result;

    use super::*;

    #[test]
    fn a_name_splits_into_words() {
        for (name, expected) in [
            ("ORDERS__HUB_URL", ["ORDERS", "HUB", "URL"]),
            ("orders.hubUrl", ["ORDERS", "HUB", "URL"]),
            ("--orders-hub-url", ["ORDERS", "HUB", "URL"]),
        ] {
            assert_eq!(words(name), expected, "{name}");
        }
    }

    #[test]
    fn only_a_web_scheme_stands_for_a_port() {
        for (scheme, port, expected) in [
            ("http", None, Some(80)),
            ("wss", None, Some(443)),
            ("https", Some(8443), Some(8443)),
            ("postgres", None, None),
            ("smtp", None, None),
        ] {
            let address = Address {
                scheme: Some(scheme.to_owned()),
                host: "db.example".to_owned(),
                port,
            };
            assert_eq!(address.known_port(), expected, "{scheme} {port:?}");
        }
    }

    #[test]
    fn the_name_of_a_variable_says_whether_its_address_is_called() -> Result<()> {
        let mut config = MapConfig::built_in()?;
        config.not_a_call.insert("ORDERS__HELP_URL".to_owned());
        for (name, is_web, is_public, expected) in [
            ("ORDERS__HUB__API_URL", false, true, Reading::Call),
            ("ORDERS__IMAGES__API_URL", false, true, Reading::Call),
            ("ORDERS__AUTH__ISSUER_URL", false, true, Reading::Call),
            ("ORDERS__AUTH__ISSUER", false, true, Reading::NoCall),
            ("ORDERS__AUTH__ISSUER", false, false, Reading::Call),
            ("WEB_OIDC_ISSUER", true, true, Reading::Call),
            ("ORDERS__AUTH__REDIRECT_URIS", false, true, Reading::NoCall),
            ("ORDERS__AUTH__REDIRECT_URIS", false, false, Reading::NoCall),
            ("WEB_REDIRECT_URI", true, true, Reading::NoCall),
            (
                "ORDERS__HTTP__CORS_ALLOWED_ORIGINS",
                false,
                true,
                Reading::NoCall,
            ),
            ("WEB_MEDIA_ORIGIN", true, true, Reading::BrowserOrigin),
            ("ORDERS__HUB__WEB_URL", false, true, Reading::NoCall),
            ("ORDERS__HELP_URL", false, true, Reading::NoCall),
        ] {
            assert_eq!(
                reading(name, is_web, is_public, &config),
                expected,
                "{name} web={is_web} public={is_public}"
            );
        }
        Ok(())
    }
}
