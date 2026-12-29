//! What the rendered objects say about places: which node a namespace belongs to, which pods a
//! Service selects and which route owns a host.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use regex::Regex;
use serde_json::Value;

use super::{
    config::MapConfig,
    kinds::{KnownKind, kind_key},
    workloads::Workload,
};
use crate::{
    platform::{
        graph::{Evidence, EvidenceType, Graph, Node, NodeId, NodeKind},
        object::{Labels, group_of, items, labels, port_at, reference, selects, text, texts},
        render::{Rendered, RenderedObject},
    },
    policy::{documents, kind_of, name_of, namespace_of},
};

const TENANT: &str = "baukit.dev/tenant";
const NAMESPACE_NAME: &str = "kubernetes.io/metadata.name";
const ENVIRONMENTS: [&str; 3] = ["-testing", "-staging", "-production"];
const PRODUCTS: &str = "products";
const CLUSTER_SERVICES: [&str; 3] = ["-rw", "-r", "-ro"];
const POSTGRESQL_PORT: u16 = 5432;
const CANARY_SERVICES: [&str; 3] = ["", "-primary", "-canary"];

/// Which node an object belongs to.
pub struct Places<'a> {
    config: &'a MapConfig,
    namespaces: BTreeMap<String, Labels>,
    tenants: BTreeSet<String>,
}

impl<'a> Places<'a> {
    fn new(rendered: &Rendered, config: &'a MapConfig) -> Self {
        let mut namespaces: BTreeMap<String, Labels> = rendered
            .objects
            .iter()
            .filter_map(|found| namespace_of(&found.object))
            .map(|name| (name.to_owned(), Labels::new()))
            .collect();
        for RenderedObject { object, .. } in &rendered.objects {
            if kind_of(object) == "Namespace" && group_of(object).is_empty() {
                let own = labels(object, "/metadata/labels");
                namespaces.insert(name_of(object).to_owned(), own);
            }
        }
        for (name, labels) in &mut namespaces {
            labels.insert(NAMESPACE_NAME.to_owned(), name.clone());
        }
        let tenants = namespaces
            .iter()
            .filter(|(_, labels)| labels.get(TENANT).is_some_and(|value| value == "true"))
            .map(|(name, _)| name.clone())
            .collect();
        Self {
            config,
            namespaces,
            tenants,
        }
    }

    pub fn labels(&self, namespace: &str) -> Option<&Labels> {
        self.namespaces.get(namespace)
    }

    pub fn is_rendered(&self, namespace: &str) -> bool {
        self.namespaces.contains_key(namespace)
    }

    pub fn has_match(&self, selector: &Value) -> bool {
        self.namespaces
            .values()
            .any(|labels| selects(selector, labels))
    }

    /// The node of an object. `names` are the names by which an exception may list it.
    pub fn node(&self, namespace: &str, names: &[&str]) -> Result<NodeId> {
        let exception = self.config.members.iter().find(|member| {
            member.namespace == namespace
                && member
                    .workload
                    .as_deref()
                    .is_none_or(|workload| names.contains(&workload))
        });
        if let Some(member) = exception {
            return Ok(member.node.clone());
        }
        match self.tenant_of(namespace) {
            Some(tenant) => NodeId::new(NodeKind::App, without_environment(tenant)),
            None => NodeId::new(NodeKind::Platform, namespace),
        }
    }

    /// The tenant namespace that `namespace` is or extends, as `orders-testing-jobs` extends
    /// `orders-testing`.
    fn tenant_of<'b>(&'b self, namespace: &'b str) -> Option<&'b str> {
        let is_tenant = self.tenants.contains(namespace);
        self.tenants
            .iter()
            .filter(|tenant| {
                let extends = namespace
                    .strip_prefix(tenant.as_str())
                    .is_some_and(|rest| rest.starts_with('-'));
                extends && (!is_tenant || without_environment(tenant) != tenant.as_str())
            })
            .map(String::as_str)
            .min_by_key(|tenant| tenant.len())
            .or_else(|| is_tenant.then_some(namespace))
    }

    /// The node of the namespace whose name, without its environment, begins the name of an object.
    /// The longest one counts, so `orders-hub-app` belongs to `orders-hub` and not to `orders`.
    fn owner_named(&self, object: &str) -> Result<Option<NodeId>> {
        self.namespaces
            .keys()
            .map(|namespace| (without_environment(namespace), namespace))
            .filter(|(name, _)| {
                object
                    .strip_prefix(name)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
            })
            .max_by_key(|(name, _)| name.len())
            .map(|(_, namespace)| self.node(namespace, &[]))
            .transpose()
    }

    /// The app whose namespace is called `name`, with or without its environment.
    pub fn app_named(&self, name: &str) -> Result<Option<NodeId>> {
        self.tenants
            .iter()
            .find(|tenant| tenant.as_str() == name || without_environment(tenant) == name)
            .map(|tenant| self.node(tenant, &[]))
            .transpose()
    }
}

/// The app nodes that every repository deploys to.
fn nodes_of_repositories(
    rendered: &Rendered,
    places: &Places<'_>,
) -> Result<BTreeMap<String, BTreeSet<NodeId>>> {
    let mut found: BTreeMap<String, BTreeSet<NodeId>> = BTreeMap::new();
    for RenderedObject { object, origin } in &rendered.objects {
        let (Some(repository), Some(namespace)) = (&origin.repository, namespace_of(object)) else {
            continue;
        };
        let node = places.node(namespace, &[name_of(object)])?;
        if node.kind() == NodeKind::App {
            found.entry(repository.clone()).or_default().insert(node);
        }
    }
    Ok(found)
}

fn without_environment(namespace: &str) -> &str {
    ENVIRONMENTS
        .iter()
        .find_map(|suffix| namespace.strip_suffix(suffix))
        .filter(|name| !name.is_empty())
        .unwrap_or(namespace)
}

/// A port as a manifest writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortName {
    Number(u16),
    Name(String),
}

impl PortName {
    pub fn at(object: &Value, pointer: &str) -> Option<Self> {
        port_at(object, pointer)
            .map(Self::Number)
            .or_else(|| text(object, pointer).map(|name| Self::Name(name.to_owned())))
    }
}

#[derive(Clone)]
struct ServicePort {
    name: Option<String>,
    number: u16,
    target: PortName,
}

pub struct Service {
    pub namespace: String,
    pub labels: Labels,
    pub address: Option<String>,
    external_name: Option<String>,
    /// The position of the workload whose pods it selects.
    pub workload: Option<usize>,
    ports: Vec<ServicePort>,
}

/// The end of a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Callee {
    pub node: NodeId,
    pub component: Option<String>,
    /// The port of the pod.
    pub port: Option<u16>,
    pub is_rendered: bool,
}

/// A public host with what answers behind it.
#[derive(Debug, Clone)]
pub struct Backend {
    pub callee: Callee,
    pub proxy: Option<NodeId>,
    /// The route that says so.
    pub route: String,
}

pub struct Cluster<'a> {
    pub rendered: &'a Rendered,
    pub places: Places<'a>,
    pub workloads: Vec<Workload>,
    pub services: BTreeMap<(String, String), Service>,
    pub hosts: BTreeMap<String, Vec<Backend>>,
    /// Those of the repository and those an admission policy adds to a namespace.
    pub policies: Vec<Value>,
    config_maps: BTreeMap<(String, String), &'a Value>,
    repositories: BTreeMap<String, BTreeSet<NodeId>>,
    no_nodes: BTreeSet<NodeId>,
    pub gaps: BTreeSet<String>,
}

impl<'a> Cluster<'a> {
    pub fn new(rendered: &'a Rendered, config: &'a MapConfig) -> Result<Self> {
        let places = Places::new(rendered, config);
        let mut workloads = Vec::new();
        for found in &rendered.objects {
            workloads.extend(Workload::of(found, &places)?);
        }
        let config_maps = rendered
            .objects
            .iter()
            .map(|found| &found.object)
            .filter(|object| kind_of(object) == "ConfigMap")
            .map(|object| (key(object), object))
            .collect();
        let mut cluster = Self {
            rendered,
            policies: policies(rendered, &places),
            repositories: nodes_of_repositories(rendered, &places)?,
            no_nodes: BTreeSet::new(),
            places,
            workloads,
            services: BTreeMap::new(),
            hosts: BTreeMap::new(),
            config_maps,
            gaps: BTreeSet::new(),
        };
        cluster.add_services();
        cluster.add_hosts()?;
        Ok(cluster)
    }

    pub fn objects(&self, group: &str, kind: &str) -> impl Iterator<Item = &'a Value> {
        objects_of(self.rendered, group, kind)
    }

    /// Who acts on a kind of custom resource, by `<group>/<Kind>`.
    pub fn kinds(&self) -> &BTreeMap<String, KnownKind> {
        &self.places.config.kinds
    }

    /// The apps that a repository deploys.
    pub fn nodes_of(&self, repository: &str) -> &BTreeSet<NodeId> {
        self.repositories.get(repository).unwrap_or(&self.no_nodes)
    }

    /// The node on whose behalf an object exists. A cluster-wide object of the GitOps repository
    /// has none.
    pub fn owner_of(&self, found: &RenderedObject) -> Result<Option<NodeId>> {
        let object = &found.object;
        let Some(namespace) = namespace_of(object) else {
            let repository = found.origin.repository.as_deref().unwrap_or_default();
            let nodes = self.nodes_of(repository);
            return Ok(nodes.first().filter(|_| nodes.len() == 1).cloned());
        };
        let own = self.places.node(namespace, &[name_of(object)])?;
        let known = self.kinds().get(&kind_key(object));
        let is_shared =
            own.kind() == NodeKind::Platform && known.is_some_and(|known| known.named_after_owner);
        if !is_shared {
            return Ok(Some(own));
        }
        let owner = self.places.owner_named(name_of(object))?;
        Ok(Some(owner.unwrap_or(own)))
    }

    /// The node and the account of a reader in the table of kinds, or `None` when its namespace is
    /// not rendered.
    pub fn reader(&self, reader: &str, own_namespace: &str) -> Result<Option<(NodeId, String)>> {
        let (namespace, account) = reader.split_once('/').unwrap_or((own_namespace, reader));
        if !self.places.is_rendered(namespace) {
            return Ok(None);
        }
        let node = self.places.node(namespace, &[account])?;
        Ok(Some((node, account.to_owned())))
    }

    pub fn config_map(&self, namespace: &str, name: &str) -> Option<&'a Value> {
        self.config_maps
            .get(&(namespace.to_owned(), name.to_owned()))
            .copied()
    }

    /// Whether a Gateway of the cluster listens under this public host.
    pub fn has_gateway_for(&self, host: &str) -> bool {
        self.objects("gateway.networking.k8s.io", "Gateway")
            .flat_map(|gateway| items(gateway, "/spec/listeners"))
            .filter_map(|listener| text(listener, "/hostname"))
            .any(|own| match own.strip_prefix('*') {
                Some(suffix) => host.ends_with(suffix),
                None => own == host,
            })
    }

    /// Writes one node for every node with a workload, with its namespaces and public hosts.
    pub fn add_nodes(&self, graph: &mut Graph) -> Result<()> {
        for workload in &self.workloads {
            let mut node = self.described(workload.node.clone());
            node.members.insert(format!("ns/{}", workload.namespace));
            graph.add_node(node)?;
        }
        for (host, backends) in &self.hosts {
            for backend in backends {
                let mut node = self.described(backend.callee.node.clone());
                node.hosts.insert(host.clone());
                graph.add_node(node)?;
            }
        }
        Ok(())
    }

    pub fn described(&self, id: NodeId) -> Node {
        let group = self.places.config.groups.get(&id).cloned();
        let is_app = id.kind() == NodeKind::App;
        Node {
            group: group.or_else(|| is_app.then(|| PRODUCTS.to_owned())),
            ..Node::new(id)
        }
    }

    /// The pods behind a Service. The namespace stands for a Service that is not rendered, and
    /// `None` means that its namespace isn't either.
    pub fn callee(
        &self,
        namespace: &str,
        name: &str,
        port: Option<&PortName>,
    ) -> Result<Option<Callee>> {
        let Some(service) = self.services.get(&(namespace.to_owned(), name.to_owned())) else {
            if !self.places.is_rendered(namespace) {
                return Ok(None);
            }
            return Ok(Some(Callee {
                node: self.places.node(namespace, &[name])?,
                component: None,
                port: None,
                is_rendered: false,
            }));
        };
        let workload = service.workload.and_then(|at| self.workloads.get(at));
        Ok(Some(Callee {
            node: match workload {
                Some(workload) => workload.node.clone(),
                None => self.places.node(namespace, &[name])?,
            },
            component: workload.map(|workload| workload.component.clone()),
            port: service.pod_port(port, workload),
            is_rendered: true,
        }))
    }

    fn add_services(&mut self) {
        for object in objects_of(self.rendered, "", "Service") {
            let namespace = namespace_of(object).unwrap_or_default().to_owned();
            let selector = labels(object, "/spec/selector");
            let workload = if selector.is_empty() {
                None
            } else {
                self.workloads.iter().position(|workload| {
                    workload.is_served()
                        && workload.namespace == namespace
                        && selector
                            .iter()
                            .all(|(key, value)| workload.labels.get(key) == Some(value))
                })
            };
            let ports = items(object, "/spec/ports").iter().filter_map(|port| {
                let number = port_at(port, "/port")?;
                Some(ServicePort {
                    name: text(port, "/name").map(str::to_owned),
                    number,
                    target: PortName::at(port, "/targetPort").unwrap_or(PortName::Number(number)),
                })
            });
            let is_external = text(object, "/spec/type") == Some("ExternalName");
            let external_name = is_external
                .then(|| text(object, "/spec/externalName").map(str::to_owned))
                .flatten();
            if is_external && external_name.is_none() {
                self.gaps.insert(format!(
                    "Service {namespace}/{} has type ExternalName without externalName",
                    name_of(object)
                ));
            }
            let service = Service {
                labels: labels(object, "/metadata/labels"),
                address: text(object, "/spec/clusterIP").map(str::to_owned),
                external_name,
                workload,
                ports: ports.collect(),
                namespace,
            };
            self.services.insert(key(object), service);
        }
        self.add_operator_services();
    }

    fn add_operator_services(&mut self) {
        let database = [ServicePort {
            name: Some("postgres".to_owned()),
            number: POSTGRESQL_PORT,
            target: PortName::Number(POSTGRESQL_PORT),
        }];
        for object in objects_of(self.rendered, "flagger.app", "Canary") {
            let target = text(object, "/spec/targetRef/name").unwrap_or_default();
            let name = text(object, "/spec/service/name").unwrap_or(target);
            let port = port_at(object, "/spec/service/port").map(|number| ServicePort {
                name: text(object, "/spec/service/portName").map(str::to_owned),
                number,
                target: PortName::at(object, "/spec/service/targetPort")
                    .unwrap_or(PortName::Number(number)),
            });
            let ports: Vec<ServicePort> = port.into_iter().collect();
            self.add_created(object, target, name, &CANARY_SERVICES, &ports);
        }
        for object in objects_of(self.rendered, "postgresql.cnpg.io", "Cluster") {
            let name = name_of(object);
            self.add_created(object, name, name, &CLUSTER_SERVICES, &database);
        }
        for object in objects_of(self.rendered, "postgresql.cnpg.io", "Pooler") {
            let name = name_of(object);
            self.add_created(object, name, name, &[""], &database);
        }
    }

    /// Adds the Services that an operator creates for `object`, as far as Git has none.
    fn add_created(
        &mut self,
        object: &Value,
        workload: &str,
        name: &str,
        suffixes: &[&str],
        ports: &[ServicePort],
    ) {
        let namespace = namespace_of(object).unwrap_or_default();
        let position = self
            .workloads
            .iter()
            .position(|found| found.namespace == namespace && found.name == workload);
        for suffix in suffixes {
            self.services
                .entry((namespace.to_owned(), format!("{name}{suffix}")))
                .or_insert_with(|| Service {
                    namespace: namespace.to_owned(),
                    labels: Labels::new(),
                    address: None,
                    external_name: None,
                    workload: position,
                    ports: ports.to_vec(),
                });
        }
    }

    fn add_hosts(&mut self) -> Result<()> {
        for object in objects_of(self.rendered, "gateway.networking.k8s.io", "HTTPRoute") {
            let hosts: Vec<&str> = texts(object, "/spec/hostnames").collect();
            let parents = items(object, "/spec/parentRefs");
            let proxy = self.gateway(object, parents)?;
            for rule in items(object, "/spec/rules") {
                self.add_backends(object, &hosts, items(rule, "/backendRefs"), proxy.as_ref())?;
            }
        }
        for object in objects_of(self.rendered, "flagger.app", "Canary") {
            let hosts: Vec<&str> = texts(object, "/spec/service/hosts").collect();
            let proxy = self.gateway(object, items(object, "/spec/service/gatewayRefs"))?;
            let target = text(object, "/spec/targetRef/name").unwrap_or_default();
            let backend = serde_json::json!({
                "name": text(object, "/spec/service/name").unwrap_or(target),
                "port": object.pointer("/spec/service/port"),
            });
            self.add_backends(object, &hosts, &[backend], proxy.as_ref())?;
        }
        self.add_ingress_routes()?;
        self.add_ingresses()
    }

    fn add_ingress_routes(&mut self) -> Result<()> {
        let rule_host = Regex::new(r"Host\(([^)]*)\)")?;
        let quoted = Regex::new("[`\"]([^`\"]+)[`\"]")?;
        for object in objects_of(self.rendered, "traefik.io", "IngressRoute") {
            let proxy = self.proxy_named("traefik");
            for route in items(object, "/spec/routes") {
                let rule = text(route, "/match").unwrap_or_default();
                let hosts: Vec<&str> = rule_host
                    .captures_iter(rule)
                    .filter_map(|found| found.get(1))
                    .flat_map(|hosts| quoted.captures_iter(hosts.as_str()))
                    .filter_map(|found| found.get(1))
                    .map(|host| host.as_str())
                    .collect();
                self.add_backends(object, &hosts, items(route, "/services"), proxy.as_ref())?;
            }
        }
        Ok(())
    }

    fn add_ingresses(&mut self) -> Result<()> {
        for object in objects_of(self.rendered, "networking.k8s.io", "Ingress") {
            let class = text(object, "/spec/ingressClassName").unwrap_or_default();
            let proxy = self.proxy_named(class);
            for rule in items(object, "/spec/rules") {
                let hosts: Vec<&str> = text(rule, "/host").into_iter().collect();
                for path in items(rule, "/http/paths") {
                    let backend = serde_json::json!({
                        "name": path.pointer("/backend/service/name"),
                        "port": path
                            .pointer("/backend/service/port/number")
                            .or_else(|| path.pointer("/backend/service/port/name")),
                    });
                    self.add_backends(object, &hosts, &[backend], proxy.as_ref())?;
                }
            }
        }
        Ok(())
    }

    fn add_backends(
        &mut self,
        route: &Value,
        hosts: &[&str],
        backends: &[Value],
        proxy: Option<&NodeId>,
    ) -> Result<()> {
        let own = namespace_of(route).unwrap_or_default();
        let route = reference(route);
        if proxy.is_none() && !hosts.is_empty() {
            self.gaps.insert(format!(
                "{route} names no proxy that is rendered, so the map leaves the proxy out"
            ));
        }
        for backend in backends {
            let namespace = text(backend, "/namespace").unwrap_or(own);
            let name = text(backend, "/name").unwrap_or_default();
            if text(backend, "/kind").is_some_and(|kind| kind != "Service") {
                continue;
            }
            let port = PortName::at(backend, "/port");
            let callee = self.callee(namespace, name, port.as_ref())?;
            if callee.as_ref().is_none_or(|callee| !callee.is_rendered) {
                self.gaps.insert(format!(
                    "{route} sends calls to the Service {namespace}/{name}, which is not rendered"
                ));
            }
            let Some(callee) = callee else {
                continue;
            };
            for host in hosts.iter().filter(|host| !host.contains('*')) {
                self.hosts
                    .entry(host.to_lowercase())
                    .or_default()
                    .push(Backend {
                        callee: callee.clone(),
                        proxy: proxy.cloned(),
                        route: route.clone(),
                    });
            }
        }
        Ok(())
    }

    /// The host that a Service of type `ExternalName` stands for.
    pub fn external_name(&self, namespace: &str, name: &str) -> Option<&str> {
        let key = (namespace.to_owned(), name.to_owned());
        self.services.get(&key)?.external_name.as_deref()
    }

    /// The proxy behind the first Gateway of a route. Its `gatewayClassName` decides, and without a
    /// rendered Gateway the namespace that should hold it, unless that is an app's.
    fn gateway(&self, route: &Value, parents: &[Value]) -> Result<Option<NodeId>> {
        let own = namespace_of(route).unwrap_or_default();
        for parent in parents {
            let namespace = text(parent, "/namespace").unwrap_or(own);
            let name = text(parent, "/name").unwrap_or_default();
            let class = self
                .objects("gateway.networking.k8s.io", "Gateway")
                .find(|gateway| {
                    namespace_of(gateway) == Some(namespace) && name_of(gateway) == name
                })
                .and_then(|gateway| text(gateway, "/spec/gatewayClassName"));
            if let Some(proxy) = class.and_then(|class| self.proxy_named(class)) {
                return Ok(Some(proxy));
            }
            let node = self.places.node(namespace, &[])?;
            if node.kind() == NodeKind::Platform && self.places.is_rendered(namespace) {
                return Ok(Some(node));
            }
        }
        Ok(None)
    }

    /// The node of the proxy that is installed under the name of its class.
    fn proxy_named(&self, class: &str) -> Option<NodeId> {
        self.workloads
            .iter()
            .filter(|workload| workload.node.kind() == NodeKind::Platform)
            .find(|workload| workload.name == class || workload.app_name() == Some(class))
            .map(|workload| workload.node.clone())
    }
}

impl Service {
    fn pod_port(&self, wanted: Option<&PortName>, workload: Option<&Workload>) -> Option<u16> {
        let found = match wanted {
            Some(wanted) => self.ports.iter().find(|port| match wanted {
                PortName::Number(number) => port.number == *number,
                PortName::Name(name) => port.name.as_ref() == Some(name),
            }),
            None => self.ports.first().filter(|_| self.ports.len() == 1),
        };
        match (found, wanted) {
            (Some(port), _) => match &port.target {
                PortName::Number(number) => Some(*number),
                PortName::Name(name) => {
                    workload.map_or(Some(port.number), |workload| workload.port_named(name))
                }
            },
            (None, Some(PortName::Number(number))) => Some(*number),
            (None, _) => None,
        }
    }
}

fn objects_of<'a>(
    rendered: &'a Rendered,
    group: &str,
    kind: &str,
) -> impl Iterator<Item = &'a Value> {
    rendered
        .objects
        .iter()
        .map(|found| &found.object)
        .filter(move |object| kind_of(object) == kind && group_of(object) == group)
}

fn key(object: &Value) -> (String, String) {
    (
        namespace_of(object).unwrap_or_default().to_owned(),
        name_of(object).to_owned(),
    )
}

/// The network policies in Git, and those that a Kyverno `GeneratingPolicy` writes into every
/// namespace it selects.
fn policies(rendered: &Rendered, places: &Places<'_>) -> Vec<Value> {
    let is_policy = |object: &Value| kind_of(object) == "NetworkPolicy";
    let mut found: BTreeMap<(String, String), Value> = rendered
        .objects
        .iter()
        .filter(|found| is_policy(&found.object))
        .map(|found| (key(&found.object), found.object.clone()))
        .collect();
    let generating = rendered
        .objects
        .iter()
        .map(|found| &found.object)
        .filter(|object| kind_of(object) == "GeneratingPolicy")
        .filter(|object| {
            items(object, "/spec/matchConstraints/resourceRules")
                .iter()
                .any(|rule| texts(rule, "/resources").any(|kind| kind == "namespaces"))
        });
    for generator in generating {
        let selector = generator
            .pointer("/spec/matchConstraints/objectSelector")
            .unwrap_or(&Value::Null);
        for part in items(generator, "/spec/generate") {
            let template = text(part, "/template/value").unwrap_or_default();
            for (namespace, labels) in &places.namespaces {
                if !selects(selector, labels) {
                    continue;
                }
                let filled = template.replace("(( variables.namespace ))", namespace);
                for policy in documents(&filled).unwrap_or_default() {
                    if is_policy(&policy) {
                        found.entry(key(&policy)).or_insert(policy);
                    }
                }
            }
        }
    }
    found.into_values().collect()
}

pub fn evidence(kind: EvidenceType, object: &str, detail: Option<&str>) -> Evidence {
    Evidence {
        kind,
        object: Some(object.to_owned()),
        file: None,
        detail: detail.map(str::to_owned),
    }
}
