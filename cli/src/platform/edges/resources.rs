//! Which app asks which controller for something with a custom resource, and which outside service
//! the controller calls for it.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, ensure};
use serde_json::Value;

use super::{
    cluster::{Cluster, PortName, evidence},
    config::MAP_CONFIG_PATH,
    externals::Externals,
    kinds::{is_built_in, kind_key},
    rbac::{Rights, custom_resource},
};
use crate::{
    platform::{
        graph::{Answer, Direction, Edge, EdgeKind, EvidenceType, ExternalCall, Graph, NodeId},
        object::{group_of, items, labels, reference, text},
        render::Origin,
    },
    policy::{kind_of, name_of, namespace_of},
};

const CERTIFICATES: &str = "cert-manager.io";
/// The API that cert-manager calls to prove that a domain belongs to the platform.
const DNS_PROVIDERS: [(&str, &str); 1] = [("cloudflare", "api.cloudflare.com")];
const TAILSCALE: &str = "tailscale";
const TAILSCALE_READER: &str = "tailscale/operator";
const TAILSCALE_ANNOTATION: &str = "tailscale.com/";
const TAILSCALE_HOST: &str = "controlplane.tailscale.com";
const SERVICE: &str = "Service";

/// The account of a controller.
struct Controller {
    node: NodeId,
    account: String,
}

/// Fails when a custom resource has a kind that neither the table nor the account of an app reads,
/// and names every such kind with its file.
pub fn ensure_known(cluster: &Cluster<'_>, rights: &Rights) -> Result<()> {
    let mut unknown: BTreeMap<String, String> = BTreeMap::new();
    for found in &cluster.rendered.objects {
        let kind = kind_key(&found.object);
        let is_known = is_built_in(group_of(&found.object))
            || cluster.kinds().contains_key(&kind)
            || rights.is_watched(&found.object);
        if !is_known {
            unknown.entry(kind).or_insert_with(|| {
                format!("{} in {}", reference(&found.object), place(&found.origin))
            });
        }
    }
    let lines: Vec<String> = unknown
        .iter()
        .map(|(kind, place)| format!("  {kind}: {place}"))
        .collect();
    ensure!(
        lines.is_empty(),
        "the map does not know who acts on these kinds; add them under [kinds] in \
         {MAP_CONFIG_PATH}:\n{}",
        lines.join("\n")
    );
    Ok(())
}

fn place(origin: &Origin) -> String {
    let path = origin.file.as_deref().unwrap_or(&origin.path);
    let path = match &origin.repository {
        Some(repository) => format!("{path} of {repository}"),
        None => path.to_owned(),
    };
    match &origin.release {
        Some(release) => format!("the chart of HelmRelease {release} in {path}"),
        None => path,
    }
}

pub fn add(cluster: &Cluster<'_>, externals: &Externals, graph: &mut Graph) -> Result<()> {
    for found in &cluster.rendered.objects {
        let object = &found.object;
        let kind = kind_key(object);
        let Some(owner) = cluster.owner_of(found)? else {
            continue;
        };
        let mut request = Request {
            cluster,
            externals,
            graph: &mut *graph,
            object,
            kind: &kind,
            owner,
        };
        if group_of(object).is_empty() && kind_of(object) == SERVICE {
            request.add_tailscale()?;
        }
        let Some(known) = cluster.kinds().get(&kind) else {
            continue;
        };
        let namespace = namespace_of(object).unwrap_or_default();
        for (position, reader) in known.readers.iter().enumerate() {
            let Some((node, account)) = cluster.reader(reader, namespace)? else {
                request.graph.add_gap(format!(
                    "nothing of `{reader}` is rendered, so the map does not show who acts on \
                     {kind}"
                ));
                continue;
            };
            let controller = Controller { node, account };
            request.add_reader(&controller, None)?;
            if position == 0 {
                if let Some(address) = known.address.as_deref().and_then(|at| text(object, at)) {
                    request.add_call(&controller, address)?;
                }
                if (group_of(object), kind_of(object)) == (CERTIFICATES, "Certificate") {
                    request.add_issuer(&controller)?;
                }
            }
        }
    }
    Ok(())
}

/// One object with its owner.
struct Request<'a, 'b> {
    cluster: &'a Cluster<'b>,
    externals: &'a Externals,
    graph: &'a mut Graph,
    object: &'a Value,
    kind: &'a str,
    owner: NodeId,
}

impl Request<'_, '_> {
    fn add_reader(&mut self, controller: &Controller, detail: Option<&str>) -> Result<()> {
        if self.owner == controller.node {
            return Ok(());
        }
        let mut edge = custom_resource(&self.owner, &controller.node, self.kind);
        edge.to_components.insert(controller.account.clone());
        edge.evidence.insert(evidence(
            EvidenceType::Manifest,
            &reference(self.object),
            detail,
        ));
        self.graph.add_edge(edge)
    }

    /// The controller calls `address` for the owner. Only its host reaches the map.
    fn add_call(&mut self, controller: &Controller, address: &str) -> Result<()> {
        let Some(address) = Endpoint::of(address) else {
            return Ok(());
        };
        let host = address.host.to_lowercase();
        let mut parts = host.split('.');
        if let (Some(name), Some(namespace), Some("svc")) =
            (parts.next(), parts.next(), parts.next())
        {
            let port = PortName::Number(address.port);
            let callee = self.cluster.callee(namespace, name, Some(&port))?;
            if callee.as_ref().is_none_or(|callee| !callee.is_rendered) {
                self.graph.add_gap(format!(
                    "{} names the Service {namespace}/{name}, which is not rendered",
                    reference(self.object)
                ));
            }
            let Some(callee) = callee.filter(|callee| callee.node != controller.node) else {
                return Ok(());
            };
            let mut edge = self.call(controller, callee.node, address.scheme);
            edge.port = callee.port;
            edge.to_components.extend(callee.component);
            return self.graph.add_edge(edge);
        }
        let node = self.externals.of_host(&host)?;
        let mut edge = self.call(controller, node.id.clone(), address.scheme);
        edge.port = Some(address.port);
        edge.external = Some(ExternalCall {
            direction: Direction::Outbound,
            service: None,
            hosts: BTreeSet::from([host]),
            personal_data: Answer::Unknown,
            data: BTreeSet::new(),
            active: Answer::Unknown,
        });
        self.graph.add_node(node)?;
        self.graph.add_edge(edge)
    }

    fn call(&self, controller: &Controller, to: NodeId, scheme: &str) -> Edge {
        let mut edge = Edge::new(controller.node.clone(), to, EdgeKind::Http, scheme);
        edge.from_components.insert(controller.account.clone());
        if self.owner != controller.node {
            edge.on_behalf_of.insert(self.owner.clone());
        }
        edge.evidence.insert(evidence(
            EvidenceType::Manifest,
            &reference(self.object),
            None,
        ));
        edge
    }

    /// Follows a certificate to the authority and the DNS provider of its issuer. An issuer that
    /// signs itself calls nobody.
    fn add_issuer(&mut self, controller: &Controller) -> Result<()> {
        let kind = text(self.object, "/spec/issuerRef/kind").unwrap_or("Issuer");
        let name = text(self.object, "/spec/issuerRef/name").unwrap_or_default();
        let namespace = namespace_of(self.object).filter(|_| kind == "Issuer");
        let issuer = self
            .cluster
            .objects(CERTIFICATES, kind)
            .find(|issuer| name_of(issuer) == name && namespace_of(issuer) == namespace);
        let Some(issuer) = issuer else {
            self.graph.add_gap(format!(
                "{} names the {kind} {name}, which is not rendered",
                reference(self.object)
            ));
            return Ok(());
        };
        if let Some(server) = text(issuer, "/spec/acme/server") {
            self.add_call(controller, server)?;
        }
        for solver in items(issuer, "/spec/acme/solvers") {
            let Some(providers) = solver.pointer("/dns01").and_then(Value::as_object) else {
                continue;
            };
            for provider in providers.keys().filter(|key| *key != "cnameStrategy") {
                let host = DNS_PROVIDERS.iter().find(|(known, _)| known == provider);
                match host {
                    Some((_, host)) => self.add_call(controller, &format!("https://{host}"))?,
                    None => self.graph.add_gap(format!(
                        "{} proves its domains through `{provider}`, whose address the map does \
                         not know",
                        reference(issuer)
                    )),
                }
            }
        }
        Ok(())
    }

    /// Tailscale publishes a Service that asks for it by its class or an annotation.
    fn add_tailscale(&mut self) -> Result<()> {
        let has_class = text(self.object, "/spec/loadBalancerClass") == Some(TAILSCALE);
        let has_annotation = labels(self.object, "/metadata/annotations")
            .keys()
            .any(|key| key.starts_with(TAILSCALE_ANNOTATION));
        if !has_class && !has_annotation {
            return Ok(());
        }
        let Some((node, account)) = self.cluster.reader(TAILSCALE_READER, "")? else {
            self.graph.add_gap(format!(
                "{} asks for Tailscale, and nothing of `{TAILSCALE_READER}` is rendered",
                reference(self.object)
            ));
            return Ok(());
        };
        let controller = Controller { node, account };
        self.kind = SERVICE;
        self.add_reader(&controller, Some("asks for Tailscale"))?;
        self.add_call(&controller, &format!("https://{TAILSCALE_HOST}"))
    }
}

/// Where a URL leads, without its user name, path and query.
#[derive(Debug, PartialEq, Eq)]
struct Endpoint<'a> {
    scheme: &'static str,
    host: &'a str,
    port: u16,
}

impl<'a> Endpoint<'a> {
    fn of(address: &'a str) -> Option<Self> {
        let (scheme, rest) = address.split_once("://")?;
        let (scheme, port) = match scheme {
            "http" => ("http", 80),
            "ssh" => ("ssh", 22),
            _ => ("https", 443),
        };
        let authority = rest.split(['/', '?', '#']).next()?;
        let authority = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, given)) => (host, given.parse().ok()?),
            None => (authority, port),
        };
        (!host.is_empty()).then_some(Self { scheme, host, port })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_endpoint_has_no_credentials() {
        for (address, expected) in [
            (
                "https://ca.example/directory",
                Some(("https", "ca.example", 443)),
            ),
            (
                "ssh://git@git.example/acme/orders",
                Some(("ssh", "git.example", 22)),
            ),
            (
                "oci://registry.example:5000/charts",
                Some(("https", "registry.example", 5000)),
            ),
            (
                "http://user:marker@hooks.example?key=marker",
                Some(("http", "hooks.example", 80)),
            ),
            ("generic", None),
        ] {
            let found = Endpoint::of(address).map(|end| (end.scheme, end.host, end.port));
            assert_eq!(found, expected, "{address}");
        }
    }
}
