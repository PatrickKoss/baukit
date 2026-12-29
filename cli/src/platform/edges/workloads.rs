use std::path::{Component, Path};

use anyhow::Result;
use serde_json::{Value, json};

use super::cluster::{Places, evidence};
use crate::{
    platform::{
        graph::{Evidence, EvidenceType, NodeId},
        object::{Labels, group_of, items, labels, port_at, reference, text},
        render::RenderedObject,
    },
    policy::{kind_of, name_of, namespace_of},
};

const APP_NAME: &str = "app.kubernetes.io/name";
const COMPONENT_LABELS: [&str; 3] = [
    "baukit.dev/process",
    "app.kubernetes.io/component",
    APP_NAME,
];

/// Pods that share one template, from Git or from a custom resource that an operator turns into
/// pods.
pub struct Workload {
    pub namespace: String,
    pub name: String,
    pub node: NodeId,
    pub component: String,
    pub labels: Labels,
    /// The spec of the pod. Empty for pods that an operator writes.
    pub pod: Value,
    pub ports: Vec<ContainerPort>,
    pub is_custom: bool,
    kind: String,
    source: Evidence,
}

pub struct ContainerPort {
    pub name: Option<String>,
    pub number: u16,
}

impl Workload {
    pub fn of(found: &RenderedObject, places: &Places<'_>) -> Result<Option<Self>> {
        let object = &found.object;
        let kind = kind_of(object);
        let template = match (group_of(object), kind) {
            ("apps", "Deployment" | "StatefulSet" | "DaemonSet") | ("batch", "Job") => {
                object.pointer("/spec/template").cloned()
            }
            ("batch", "CronJob") => object.pointer("/spec/jobTemplate/spec/template").cloned(),
            _ => operator_pods(object),
        };
        let Some(template) = template else {
            return Ok(None);
        };
        let namespace = namespace_of(object).unwrap_or("default");
        let name = name_of(object);
        let labels = labels(&template, "/metadata/labels");
        let component = COMPONENT_LABELS
            .iter()
            .find_map(|label| labels.get(*label).cloned())
            .unwrap_or_else(|| if kind == "Job" { "job" } else { name }.to_owned());
        let mut names: Vec<&str> = labels
            .get(APP_NAME)
            .map(String::as_str)
            .into_iter()
            .collect();
        names.push(name);
        let containers = ["/spec/containers", "/spec/initContainers"];
        let ports = containers
            .iter()
            .flat_map(|containers| items(&template, containers))
            .flat_map(|container| items(container, "/ports"))
            .filter(|port| is_tcp(port))
            .filter_map(|port| {
                Some(ContainerPort {
                    name: text(port, "/name").map(str::to_owned),
                    number: port_at(port, "/containerPort")?,
                })
            })
            .collect();
        Ok(Some(Self {
            node: places.node(namespace, &names)?,
            component,
            ports,
            is_custom: !matches!(group_of(object), "apps" | "batch"),
            kind: kind.to_owned(),
            source: source(found),
            pod: template.get("spec").cloned().unwrap_or_default(),
            namespace: namespace.to_owned(),
            name: name.to_owned(),
            labels,
        }))
    }

    pub fn app_name(&self) -> Option<&str> {
        self.labels.get(APP_NAME).map(String::as_str)
    }

    /// Whether a Service may stand before it.
    pub fn is_served(&self) -> bool {
        !matches!(self.kind.as_str(), "Job" | "CronJob")
    }

    pub fn port_named(&self, name: &str) -> Option<u16> {
        self.ports
            .iter()
            .find(|port| port.name.as_deref() == Some(name))
            .map(|port| port.number)
    }

    pub fn evidence(&self, kind: EvidenceType, detail: &str) -> Evidence {
        Evidence {
            kind,
            detail: Some(detail.to_owned()),
            ..self.source.clone()
        }
    }
}

pub fn is_tcp(port: &Value) -> bool {
    text(port, "/protocol").is_none_or(|protocol| protocol == "TCP")
}

/// What proves a fact about the pods. A chart can write the time into the name of a Job, so a Job
/// is named by its release or its folder.
fn source(found: &RenderedObject) -> Evidence {
    if kind_of(&found.object) != "Job" {
        return evidence(EvidenceType::Manifest, &reference(&found.object), None);
    }
    if let Some(release) = &found.origin.release {
        return evidence(
            EvidenceType::Manifest,
            &format!("HelmRelease/{release}"),
            None,
        );
    }
    let path = &found.origin.path;
    let is_plain = !path.is_empty()
        && Path::new(path)
            .components()
            .all(|part| matches!(part, Component::Normal(_)));
    let namespace = namespace_of(&found.object).unwrap_or("default");
    Evidence {
        kind: EvidenceType::Manifest,
        object: (!is_plain).then(|| format!("Namespace/{namespace}")),
        file: is_plain.then(|| path.clone()),
        detail: None,
    }
}

/// The labels and ports of the pods that an operator creates, as its documentation states them.
fn operator_pods(object: &Value) -> Option<Value> {
    let name = name_of(object);
    let (own, ports) = match (group_of(object), kind_of(object)) {
        ("postgresql.cnpg.io", "Cluster") => (
            json!({
                "cnpg.io/cluster": name,
                "cnpg.io/podRole": "instance",
                (APP_NAME): "postgresql",
            }),
            json!([
                {"name": "postgresql", "containerPort": 5432},
                {"name": "metrics", "containerPort": 9187},
                {"name": "status", "containerPort": 8000},
            ]),
        ),
        ("postgresql.cnpg.io", "Pooler") => (
            json!({"cnpg.io/poolerName": name, "cnpg.io/podRole": "pooler"}),
            json!([
                {"name": "pgbouncer", "containerPort": 5432},
                {"name": "metrics", "containerPort": 9127},
            ]),
        ),
        ("monitoring.coreos.com", "Prometheus") => (
            json!({
                (APP_NAME): "prometheus",
                "app.kubernetes.io/instance": name,
                "prometheus": name,
            }),
            json!([{"name": "http-web", "containerPort": 9090}]),
        ),
        ("monitoring.coreos.com", "Alertmanager") => (
            json!({
                (APP_NAME): "alertmanager",
                "app.kubernetes.io/instance": name,
                "alertmanager": name,
            }),
            json!([{"name": "http-web", "containerPort": 9093}]),
        ),
        _ => return None,
    };
    let mut all = serde_json::Map::new();
    for pointer in [
        "/spec/inheritedMetadata/labels",
        "/spec/template/metadata/labels",
        "/spec/podMetadata/labels",
    ] {
        let given = object.pointer(pointer).and_then(Value::as_object);
        all.extend(given.cloned().unwrap_or_default());
    }
    all.extend(own.as_object().cloned().unwrap_or_default());
    Some(json!({
        "metadata": {"labels": all},
        "spec": {"containers": [{"ports": ports}]},
    }))
}
