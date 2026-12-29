use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};
use serde::Deserialize;

use super::ProductFiles;
use crate::{
    compliance::inventory::model::{Caller, Side},
    components::Components,
    manifest::{AuthProvider, Manifest},
};

pub(super) const MANIFEST: &str = "baukit.toml";
pub(super) const DATA_INVENTORY: &str = "data-inventory.toml";
pub(super) const DEPLOY_VALUES: &str = "deploy/values.yaml";
pub(super) const GITOPS_DIR: &str = "deploy/gitops";
pub(super) const OPENAPI: &str = "backend/openapi.json";
pub(super) const MODELS_DIR: &str = "models";
pub(super) const SUITE_HUB: &str = "Suite hub";
pub(super) const TODO: &str = "TODO";

/// The destination name `baukit-suite` opens its connections to linked peer apps under.
const SUITE_PEER: &str = "suite-peer";

/// Who runs the product, from the optional `[architecture.operator]` section of `baukit.toml`.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Operator {
    pub name: String,
    pub location: String,
    #[serde(default)]
    pub hosting: Option<String>,
}

/// A party the product sends data to, merged over its `[egress.*]` entries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Recipient {
    pub roles: BTreeSet<String>,
    pub locations: BTreeSet<String>,
    pub purposes: BTreeSet<String>,
    pub data: BTreeSet<String>,
    /// The data classes each process sends, from the entries that name it in `callers`.
    pub calls: BTreeMap<Caller, BTreeSet<String>>,
    /// Whether only the web or mobile app reaches it, so no process of the containers does.
    pub client_only: bool,
}

/// The peer apps the product links accounts with, from its `[egress.suite-peer]` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SuitePeer {
    pub recipient: String,
    pub callers: BTreeSet<Caller>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NetworkPolicy {
    pub file: String,
    pub name: String,
    pub types: Vec<String>,
    pub ingress_ports: BTreeSet<String>,
    pub egress_ports: BTreeSet<String>,
}

/// The operations of one OpenAPI tag under one set of auth schemes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct InterfaceKey {
    pub tag: String,
    pub auth: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProductModel {
    pub name: String,
    pub configured: bool,
}

/// Everything the document shows, read from static files only.
#[derive(Debug, Clone)]
pub(super) struct Facts {
    pub app: String,
    pub components: Components,
    pub auth: Option<AuthProvider>,
    pub operator: Option<Operator>,
    pub recipients: BTreeMap<String, Recipient>,
    pub suite_peer: Option<SuitePeer>,
    pub stored: BTreeSet<String>,
    pub hosts: BTreeMap<String, BTreeSet<String>>,
    pub network_policies: Vec<NetworkPolicy>,
    pub interfaces: BTreeMap<InterfaceKey, BTreeSet<String>>,
    pub product_models: Vec<ProductModel>,
    pub gaps: Vec<String>,
}

impl Facts {
    pub(super) fn idp_name(&self) -> Option<&'static str> {
        self.auth.map(|auth| match auth {
            AuthProvider::Oidc => "Keycloak",
            AuthProvider::Clerk => "Clerk",
            AuthProvider::Workos => "WorkOS",
        })
    }
}

pub(super) fn collect(files: &impl ProductFiles) -> Result<Facts> {
    let source = files
        .read(MANIFEST)?
        .with_context(|| format!("{MANIFEST} is missing; run this command at a product root"))?;
    let manifest: Manifest =
        toml::from_str(&source).with_context(|| format!("could not parse {MANIFEST}"))?;
    let mut gaps = Vec::new();
    let operator = operator(&source)?;
    if operator.is_none() {
        gaps.push(format!(
            "operator: {TODO}. Add `[architecture.operator]` with `name` and `location` to {MANIFEST}."
        ));
    }
    let components = manifest.capabilities.components;
    let inventory = match files.read(DATA_INVENTORY)? {
        Some(text) => inventory(&text, &manifest.app.name, components, &mut gaps)?,
        None => {
            gaps.push(format!(
                "{DATA_INVENTORY} is missing, so the document shows no recipients or data classes."
            ));
            InventoryFacts::default()
        }
    };
    let mut facts = Facts {
        app: manifest.app.name,
        components,
        auth: manifest.capabilities.auth,
        operator,
        recipients: inventory.recipients,
        suite_peer: inventory.suite_peer,
        stored: inventory.stored,
        hosts: BTreeMap::new(),
        network_policies: network_policies(files)?,
        interfaces: BTreeMap::new(),
        product_models: product_models(files)?,
        gaps,
    };
    if components.backend() {
        match files.read(DEPLOY_VALUES)? {
            Some(text) => facts.hosts = hosts(&text)?,
            None => facts.gaps.push(format!(
                "{DEPLOY_VALUES} is missing, so the document lists no hosts."
            )),
        }
        match files.read(OPENAPI)? {
            Some(text) => facts.interfaces = interfaces(&text)?,
            None => facts.gaps.push(format!(
                "{OPENAPI} is missing, so the document lists no interfaces."
            )),
        }
    }
    let idp = facts.idp_name();
    ensure_recipient(&mut facts, idp, "identity provider");
    let hub = components.platform().then_some(SUITE_HUB);
    ensure_recipient(&mut facts, hub, "suite hub");
    Ok(facts)
}

/// A node the capabilities imply but the data inventory does not list still shows, with its
/// unknown fields marked as a gap.
fn ensure_recipient(facts: &mut Facts, name: Option<&str>, what: &str) {
    let Some(name) = name else { return };
    if facts.recipients.contains_key(name) {
        return;
    }
    facts.gaps.push(format!(
        "{name} ({what}) has no `[egress.*]` entry in {DATA_INVENTORY}: role, location and calling process {TODO}."
    ));
    facts.recipients.insert(
        name.to_owned(),
        Recipient {
            roles: BTreeSet::from([TODO.to_owned()]),
            locations: BTreeSet::from([TODO.to_owned()]),
            ..Recipient::default()
        },
    );
}

#[derive(Deserialize)]
struct ArchitectureSection {
    #[serde(default)]
    architecture: Option<Architecture>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Architecture {
    #[serde(default)]
    operator: Option<Operator>,
}

fn operator(manifest: &str) -> Result<Option<Operator>> {
    let section: ArchitectureSection = toml::from_str(manifest)
        .with_context(|| format!("invalid `[architecture]` in {MANIFEST}"))?;
    Ok(section
        .architecture
        .and_then(|architecture| architecture.operator))
}

#[derive(Deserialize)]
struct Inventory {
    #[serde(default)]
    egress: BTreeMap<String, Egress>,
    #[serde(default)]
    tables: BTreeMap<String, Table>,
}

#[derive(Deserialize)]
struct Egress {
    recipient: String,
    role: String,
    purpose: String,
    location: String,
    #[serde(default)]
    data: Vec<String>,
    #[serde(default)]
    callers: BTreeSet<Caller>,
    #[serde(default)]
    side: Side,
}

#[derive(Deserialize)]
struct Table {
    #[serde(default)]
    columns: BTreeMap<String, Column>,
}

#[derive(Deserialize)]
struct Column {
    category: String,
    #[serde(default)]
    personal: bool,
}

#[derive(Default)]
struct InventoryFacts {
    recipients: BTreeMap<String, Recipient>,
    suite_peer: Option<SuitePeer>,
    stored: BTreeSet<String>,
}

/// Reads the inventory. A call of the product to itself, such as the readiness probe, reaches no
/// other party and stays out of the picture.
fn inventory(
    text: &str,
    app: &str,
    components: Components,
    gaps: &mut Vec<String>,
) -> Result<InventoryFacts> {
    let inventory: Inventory =
        toml::from_str(text).with_context(|| format!("could not parse {DATA_INVENTORY}"))?;
    let mut facts = InventoryFacts::default();
    for (name, egress) in inventory.egress {
        if egress.recipient == app {
            continue;
        }
        let from_client = egress.side == Side::Client;
        let callers = if from_client {
            BTreeSet::new()
        } else {
            drawn_callers(&name, &egress, components, gaps)
        };
        if name == SUITE_PEER {
            facts.suite_peer = Some(SuitePeer {
                recipient: egress.recipient.clone(),
                callers: callers.clone(),
            });
        }
        let recipient = facts
            .recipients
            .entry(egress.recipient)
            .or_insert_with(|| Recipient {
                client_only: true,
                ..Recipient::default()
            });
        recipient.client_only &= from_client;
        recipient.roles.insert(egress.role);
        recipient.locations.insert(egress.location);
        recipient.purposes.insert(egress.purpose);
        for caller in callers {
            recipient
                .calls
                .entry(caller)
                .or_default()
                .extend(egress.data.iter().cloned());
        }
        recipient.data.extend(egress.data);
    }
    facts.stored = inventory
        .tables
        .into_values()
        .flat_map(|table| table.columns.into_values())
        .filter(|column| column.personal)
        .map(|column| column.category)
        .collect();
    Ok(facts)
}

/// The callers of an entry that the product runs. An entry without `callers`, and a caller the
/// product does not run, become gaps.
fn drawn_callers(
    name: &str,
    egress: &Egress,
    components: Components,
    gaps: &mut Vec<String>,
) -> BTreeSet<Caller> {
    let recipient = &egress.recipient;
    if egress.callers.is_empty() {
        gaps.push(format!(
            "`[egress.{name}]` in {DATA_INVENTORY} has no `callers`, so this page does not show which process calls {recipient}."
        ));
    }
    let (drawn, absent): (BTreeSet<Caller>, BTreeSet<Caller>) = egress
        .callers
        .iter()
        .partition(|caller| runs(components, **caller));
    for caller in absent {
        gaps.push(format!(
            "`[egress.{name}]` in {DATA_INVENTORY} names the caller `{}`, which this product does not run, so this page leaves out that call to {recipient}.",
            caller.key()
        ));
    }
    drawn
}

fn runs(components: Components, caller: Caller) -> bool {
    match caller {
        Caller::Api | Caller::MigrationJob => components.backend(),
        Caller::Worker => components.backend() && components.worker(),
        Caller::OutsideChart => true,
    }
}

const HOST_KEY_SUFFIXES: [&str; 2] = ["hosts", "Hosts"];

/// Every https URL in the deploy values, and every entry of a `*Hosts` list, by the keys that
/// name it.
fn hosts(text: &str) -> Result<BTreeMap<String, BTreeSet<String>>> {
    let values: serde_yaml_ng::Value = serde_yaml_ng::from_str(text)
        .with_context(|| format!("could not parse {DEPLOY_VALUES}"))?;
    let mut hosts = BTreeMap::new();
    walk_hosts(&values, "", false, &mut hosts);
    Ok(hosts)
}

fn walk_hosts(
    value: &serde_yaml_ng::Value,
    key: &str,
    host_list: bool,
    hosts: &mut BTreeMap<String, BTreeSet<String>>,
) {
    match value {
        serde_yaml_ng::Value::Mapping(mapping) => {
            for (child_key, child) in mapping {
                let Some(name) = child_key.as_str() else {
                    continue;
                };
                let path = if key.is_empty() {
                    name.to_owned()
                } else {
                    format!("{key}.{name}")
                };
                let list = HOST_KEY_SUFFIXES
                    .iter()
                    .any(|suffix| name.ends_with(suffix));
                walk_hosts(child, &path, list, hosts);
            }
        }
        serde_yaml_ng::Value::Sequence(items) => {
            for item in items {
                walk_hosts(item, key, host_list, hosts);
            }
        }
        serde_yaml_ng::Value::String(text) => {
            let host = text
                .strip_prefix("https://")
                .and_then(|rest| rest.split(['/', ':', '?']).next())
                .or_else(|| host_list.then_some(text.as_str()))
                .filter(|host| !host.is_empty());
            if let Some(host) = host {
                hosts
                    .entry(host.to_owned())
                    .or_default()
                    .insert(key.to_owned());
            }
        }
        _ => {}
    }
}

#[derive(Deserialize)]
struct PolicyDocument {
    kind: Option<String>,
    metadata: Option<PolicyMetadata>,
    spec: Option<PolicySpec>,
}

#[derive(Deserialize)]
struct PolicyMetadata {
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PolicySpec {
    #[serde(default)]
    policy_types: Vec<String>,
    #[serde(default)]
    ingress: Vec<PolicyRule>,
    #[serde(default)]
    egress: Vec<PolicyRule>,
}

#[derive(Deserialize)]
struct PolicyRule {
    #[serde(default)]
    ports: Vec<PolicyPort>,
}

#[derive(Deserialize)]
struct PolicyPort {
    protocol: Option<String>,
    port: Option<serde_yaml_ng::Value>,
}

fn network_policies(files: &impl ProductFiles) -> Result<Vec<NetworkPolicy>> {
    let mut policies = Vec::new();
    for file in files.list(GITOPS_DIR)? {
        if !(file.ends_with(".yaml") || file.ends_with(".yml")) {
            continue;
        }
        let Some(text) = files.read(&file)? else {
            continue;
        };
        if !text.contains("NetworkPolicy") {
            continue;
        }
        for document in serde_yaml_ng::Deserializer::from_str(&text) {
            let Ok(document) = PolicyDocument::deserialize(document) else {
                continue;
            };
            if document.kind.as_deref() != Some("NetworkPolicy") {
                continue;
            }
            policies.push(network_policy(&file, document));
        }
    }
    Ok(policies)
}

fn network_policy(file: &str, document: PolicyDocument) -> NetworkPolicy {
    let spec = document.spec.unwrap_or(PolicySpec {
        policy_types: Vec::new(),
        ingress: Vec::new(),
        egress: Vec::new(),
    });
    NetworkPolicy {
        file: file.to_owned(),
        name: document
            .metadata
            .and_then(|metadata| metadata.name)
            .unwrap_or_else(|| TODO.to_owned()),
        types: spec.policy_types,
        ingress_ports: ports(&spec.ingress),
        egress_ports: ports(&spec.egress),
    }
}

fn ports(rules: &[PolicyRule]) -> BTreeSet<String> {
    rules
        .iter()
        .flat_map(|rule| &rule.ports)
        .map(|port| {
            let protocol = port.protocol.as_deref().unwrap_or("TCP");
            match &port.port {
                Some(serde_yaml_ng::Value::Number(number)) => format!("{protocol} {number}"),
                Some(serde_yaml_ng::Value::String(name)) => format!("{protocol} {name}"),
                _ => format!("{protocol} any"),
            }
        })
        .collect()
}

const HTTP_METHODS: [&str; 8] = [
    "get", "put", "post", "delete", "options", "head", "patch", "trace",
];
const UNTAGGED: &str = "untagged";
const NO_AUTH: &str = "none";

fn interfaces(text: &str) -> Result<BTreeMap<InterfaceKey, BTreeSet<String>>> {
    let document: serde_json::Value =
        serde_json::from_str(text).with_context(|| format!("could not parse {OPENAPI}"))?;
    let default_security = document.get("security");
    let mut interfaces: BTreeMap<InterfaceKey, BTreeSet<String>> = BTreeMap::new();
    let Some(paths) = document.get("paths").and_then(serde_json::Value::as_object) else {
        return Ok(interfaces);
    };
    for (path, item) in paths {
        for method in HTTP_METHODS {
            let Some(operation) = item.get(method) else {
                continue;
            };
            let auth = auth_schemes(operation.get("security").or(default_security));
            let tags = operation
                .get("tags")
                .and_then(serde_json::Value::as_array)
                .map(|tags| {
                    tags.iter()
                        .filter_map(serde_json::Value::as_str)
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                })
                .filter(|tags| !tags.is_empty())
                .unwrap_or_else(|| vec![UNTAGGED.to_owned()]);
            for tag in tags {
                interfaces
                    .entry(InterfaceKey {
                        tag,
                        auth: auth.clone(),
                    })
                    .or_default()
                    .insert(format!("{} {path}", method.to_ascii_uppercase()));
            }
        }
    }
    Ok(interfaces)
}

fn auth_schemes(security: Option<&serde_json::Value>) -> String {
    let schemes: BTreeSet<&str> = security
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_object)
        .flat_map(|requirement| requirement.keys().map(String::as_str))
        .collect();
    if schemes.is_empty() {
        NO_AUTH.to_owned()
    } else {
        schemes.into_iter().collect::<Vec<_>>().join(", ")
    }
}

fn product_models(files: &impl ProductFiles) -> Result<Vec<ProductModel>> {
    let listed = files.list(MODELS_DIR)?;
    let mut models = Vec::new();
    for file in &listed {
        let Some((dir, name)) = file
            .strip_prefix("models/")
            .and_then(|rest| rest.split_once('/'))
        else {
            continue;
        };
        if name != format!("{dir}.tla") {
            continue;
        }
        let config = format!("models/{dir}/{dir}.cfg");
        models.push(ProductModel {
            name: dir.to_owned(),
            configured: listed.contains(&config),
        });
    }
    Ok(models)
}
