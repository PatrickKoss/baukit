//! Turns one render into the inputs of `kyverno apply`. Offline, CEL `resource.List` sees only a
//! `--context-file`, errors on a kind with no object there, and a list over all namespaces (`""`)
//! returns only objects without a namespace (KY-0). The context therefore carries the whole render
//! plus an empty stand-in in namespace `""` for every listed kind the render lacks, so a list in
//! the release namespace never returns a stand-in.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde_json::{Value, json};

use super::{embedded::Policies, render::Profile};

/// A product release pins every image by digest; values files carry placeholder tags.
const RELEASE_DIGEST: &str =
    "@sha256:0000000000000000000000000000000000000000000000000000000000000000";
const POD_SPEC_POINTERS: [&str; 3] = [
    "/spec",
    "/spec/template/spec",
    "/spec/jobTemplate/spec/template/spec",
];
const CONTAINER_KEYS: [&str; 2] = ["containers", "initContainers"];
const STAND_IN_NAME: &str = "baukit-empty-list";
const APPLIER: &str = "flux-reconciler";
const BUILT_IN_GROUPS: [&str; 15] = [
    "",
    "admissionregistration.k8s.io",
    "apiextensions.k8s.io",
    "apps",
    "autoscaling",
    "batch",
    "certificates.k8s.io",
    "coordination.k8s.io",
    "discovery.k8s.io",
    "events.k8s.io",
    "networking.k8s.io",
    "node.k8s.io",
    "policy",
    "rbac.authorization.k8s.io",
    "scheduling.k8s.io",
];
const CLUSTER_SCOPED: [&str; 7] = [
    "ClusterRole",
    "ClusterRoleBinding",
    "CustomResourceDefinition",
    "GatewayClass",
    "Namespace",
    "PriorityClass",
    "StorageClass",
];
/// `(plural, kind)` for kinds a policy may list that a render need not contain.
const KNOWN_KINDS: [(&str, &str); 17] = [
    ("configmaps", "ConfigMap"),
    ("cronjobs", "CronJob"),
    ("daemonsets", "DaemonSet"),
    ("deployments", "Deployment"),
    ("gatewayclasses", "GatewayClass"),
    ("gateways", "Gateway"),
    ("horizontalpodautoscalers", "HorizontalPodAutoscaler"),
    ("httproutes", "HTTPRoute"),
    ("ingresses", "Ingress"),
    ("ingressroutes", "IngressRoute"),
    ("ingressroutetcps", "IngressRouteTCP"),
    ("jobs", "Job"),
    ("networkpolicies", "NetworkPolicy"),
    ("poddisruptionbudgets", "PodDisruptionBudget"),
    ("pods", "Pod"),
    ("services", "Service"),
    ("statefulsets", "StatefulSet"),
];

#[derive(Debug)]
pub struct ApplyFiles {
    pub resources: PathBuf,
    pub context: PathBuf,
    pub values: PathBuf,
    pub userinfo: PathBuf,
    pub crds: Option<PathBuf>,
}

pub fn prepare(profile: &Profile, policies: &Policies, work: &Path) -> Result<ApplyFiles> {
    let dir = work.join(format!("profile-{}", profile.name));
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let namespace = profile.namespace.as_str();
    let mut objects = vec![json!({
        "apiVersion": "v1",
        "kind": "Namespace",
        "metadata": {"name": namespace, "labels": policies.tenant_labels},
    })];
    objects.extend(
        profile
            .objects
            .iter()
            .cloned()
            .map(|object| in_namespace(object, namespace)),
    );
    if profile.pin_digests {
        for object in &mut objects {
            pin_release_digests(object);
        }
    }
    let mut context_objects = objects.clone();
    context_objects.extend(stand_ins(&objects, &policies.listed)?);
    let stubs = stub_crds(&context_objects);
    let crds = if stubs.is_empty() {
        None
    } else {
        let path = dir.join("crds.yaml");
        fs::write(&path, yaml_stream(&stubs)?)
            .with_context(|| format!("writing {}", path.display()))?;
        Some(path)
    };
    let files = ApplyFiles {
        resources: dir.join("resources.yaml"),
        context: dir.join("context.json"),
        values: dir.join("values.json"),
        userinfo: dir.join("userinfo.json"),
        crds,
    };
    fs::write(&files.resources, yaml_stream(&objects)?)
        .with_context(|| format!("writing {}", files.resources.display()))?;
    write_json(
        &files.context,
        &json!({
            "apiVersion": "cli.kyverno.io/v1alpha1",
            "kind": "Context",
            "metadata": {"name": "render"},
            "spec": {"resources": context_objects},
        }),
    )?;
    write_json(
        &files.values,
        &json!({
            "apiVersion": "cli.kyverno.io/v1alpha1",
            "kind": "Values",
            "metadata": {"name": "namespaces"},
            "namespaceSelector": [{"name": namespace, "labels": policies.tenant_labels}],
        }),
    )?;
    write_json(
        &files.userinfo,
        &json!({
            "apiVersion": "cli.kyverno.io/v1alpha1",
            "kind": "UserInfo",
            "metadata": {"name": "applier"},
            "userInfo": {
                "username": format!("system:serviceaccount:{namespace}:{APPLIER}"),
                "groups": ["system:serviceaccounts", format!("system:serviceaccounts:{namespace}"), "system:authenticated"],
            },
        }),
    )?;
    Ok(files)
}

pub fn apply_args(policies: &Policies, files: &ApplyFiles) -> Vec<String> {
    let path = |path: &Path| path.display().to_string();
    let mut args = vec![
        "apply".to_owned(),
        path(&policies.dir),
        "--resource".to_owned(),
        path(&files.resources),
        format!("--values-file={}", path(&files.values)),
        format!("--context-file={}", path(&files.context)),
        "--userinfo".to_owned(),
        path(&files.userinfo),
        "--policy-report".to_owned(),
        "--output-format".to_owned(),
        "json".to_owned(),
    ];
    if let Some(crds) = &files.crds {
        args.extend(["--crd-paths".to_owned(), path(crds)]);
    }
    args
}

/// JSON documents in one YAML stream; JSON is YAML.
fn yaml_stream(objects: &[Value]) -> Result<String> {
    objects
        .iter()
        .map(|object| serde_json::to_string(object).map(|text| format!("---\n{text}\n")))
        .collect::<Result<String, _>>()
        .context("serializing a rendered object")
}

fn write_json(path: &Path, value: &Value) -> Result<()> {
    fs::write(path, serde_json::to_string(value)?)
        .with_context(|| format!("writing {}", path.display()))
}

fn kind_of(object: &Value) -> &str {
    object
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn api_version_of(object: &Value) -> &str {
    object
        .get("apiVersion")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn group_of(api_version: &str) -> &str {
    api_version.rsplit_once('/').map_or("", |(group, _)| group)
}

fn in_namespace(mut object: Value, namespace: &str) -> Value {
    if CLUSTER_SCOPED.contains(&kind_of(&object)) {
        return object;
    }
    if let Some(metadata) = object.get_mut("metadata").and_then(Value::as_object_mut) {
        metadata
            .entry("namespace")
            .or_insert_with(|| Value::String(namespace.to_owned()));
    }
    object
}

fn pin_release_digests(object: &mut Value) {
    for pointer in POD_SPEC_POINTERS {
        let Some(spec) = object.pointer_mut(pointer) else {
            continue;
        };
        for key in CONTAINER_KEYS {
            let Some(containers) = spec.get_mut(key).and_then(Value::as_array_mut) else {
                continue;
            };
            for container in containers {
                if let Some(image) = container.get_mut("image")
                    && let Some(text) = image.as_str()
                    && !text.is_empty()
                    && !text.contains("@sha256:")
                {
                    *image = Value::String(format!("{text}{RELEASE_DIGEST}"));
                }
            }
        }
    }
}

/// Kubernetes' default plural: lowercase, `y` to `ies`, `s`, `x`, `ch` and `sh` take `es`.
fn plural_of(kind: &str) -> String {
    let lower = kind.to_lowercase();
    if let Some(stem) = lower.strip_suffix('y')
        && !stem.ends_with(['a', 'e', 'i', 'o', 'u'])
    {
        return format!("{stem}ies");
    }
    if lower.ends_with(['s', 'x']) || lower.ends_with("ch") || lower.ends_with("sh") {
        return format!("{lower}es");
    }
    format!("{lower}s")
}

fn stand_ins(objects: &[Value], listed: &BTreeSet<(String, String)>) -> Result<Vec<Value>> {
    let mut kinds: BTreeMap<String, String> = KNOWN_KINDS
        .iter()
        .map(|(plural, kind)| ((*plural).to_owned(), (*kind).to_owned()))
        .collect();
    kinds.extend(
        objects
            .iter()
            .map(|object| (plural_of(kind_of(object)), kind_of(object).to_owned())),
    );
    let present: BTreeSet<&str> = objects.iter().map(kind_of).collect();
    let mut stand_ins = Vec::new();
    for (api_version, plural) in listed {
        let kind = kinds.get(plural).with_context(|| {
            format!("a policy lists {plural}, which has no known kind; add it to KNOWN_KINDS")
        })?;
        if !present.contains(kind.as_str()) {
            stand_ins.push(json!({
                "apiVersion": api_version,
                "kind": kind,
                "metadata": {"name": STAND_IN_NAME, "namespace": ""},
                "spec": {},
            }));
        }
    }
    Ok(stand_ins)
}

/// A schemaless CRD for each custom kind, so kyverno parses it. The platform owns the real CRDs;
/// policies only read the fields.
fn stub_crds(objects: &[Value]) -> Vec<Value> {
    let custom: BTreeSet<(&str, &str)> = objects
        .iter()
        .map(|object| (api_version_of(object), kind_of(object)))
        .filter(|(api_version, _)| !BUILT_IN_GROUPS.contains(&group_of(api_version)))
        .collect();
    custom
        .into_iter()
        .filter_map(|(api_version, kind)| {
            let (group, version) = api_version.rsplit_once('/')?;
            let plural = plural_of(kind);
            let scope = if CLUSTER_SCOPED.contains(&kind) { "Cluster" } else { "Namespaced" };
            Some(json!({
                "apiVersion": "apiextensions.k8s.io/v1",
                "kind": "CustomResourceDefinition",
                "metadata": {"name": format!("{plural}.{group}")},
                "spec": {
                    "group": group,
                    "names": {"kind": kind, "listKind": format!("{kind}List"), "plural": plural, "singular": kind.to_lowercase()},
                    "scope": scope,
                    "versions": [{
                        "name": version,
                        "served": true,
                        "storage": true,
                        "schema": {"openAPIV3Schema": {"type": "object", "x-kubernetes-preserve-unknown-fields": true}},
                    }],
                },
            }))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plural_follows_the_kubernetes_default() {
        let plurals = [
            "Canary",
            "IngressRoute",
            "IngressRouteTCP",
            "NetworkPolicy",
            "Middleware",
            "Ingress",
            "Gateway",
        ]
        .map(plural_of);
        assert_eq!(
            plurals,
            [
                "canaries",
                "ingressroutes",
                "ingressroutetcps",
                "networkpolicies",
                "middlewares",
                "ingresses",
                "gateways"
            ]
        );
    }

    #[test]
    fn stand_ins_cover_listed_kinds_the_render_lacks() -> Result<()> {
        let objects = [json!({"apiVersion": "apps/v1", "kind": "Deployment"})];
        let listed = BTreeSet::from([
            ("apps/v1".to_owned(), "deployments".to_owned()),
            ("policy/v1".to_owned(), "poddisruptionbudgets".to_owned()),
        ]);
        let stand_ins = stand_ins(&objects, &listed)?;
        assert_eq!(stand_ins.len(), 1);
        assert_eq!(stand_ins.first().map(kind_of), Some("PodDisruptionBudget"));
        assert_eq!(
            stand_ins
                .first()
                .and_then(|object| object.pointer("/metadata/namespace")),
            Some(&json!(""))
        );
        Ok(())
    }

    #[test]
    fn every_embedded_list_call_has_a_known_kind() -> Result<()> {
        let work = tempfile::tempdir()?;
        let policies = super::super::embedded::write_policies(work.path())?;
        assert!(!policies.listed.is_empty());
        for (_, plural) in &policies.listed {
            assert!(
                KNOWN_KINDS.iter().any(|(known, _)| known == plural),
                "{plural} is not in KNOWN_KINDS"
            );
        }
        Ok(())
    }

    #[test]
    fn an_unknown_listed_plural_is_an_error() {
        let listed = BTreeSet::from([("example.com/v1".to_owned(), "widgets".to_owned())]);
        assert!(stand_ins(&[], &listed).is_err());
    }

    #[test]
    fn pins_tags_and_keeps_digests() {
        let mut object = json!({"spec": {"template": {"spec": {"containers": [{"image": "ghcr.io/a:1"}, {"image": "ghcr.io/b@sha256:ab"}]}}}});
        pin_release_digests(&mut object);
        assert_eq!(
            object.pointer("/spec/template/spec/containers/0/image"),
            Some(&json!(format!("ghcr.io/a:1{RELEASE_DIGEST}")))
        );
        assert_eq!(
            object.pointer("/spec/template/spec/containers/1/image"),
            Some(&json!("ghcr.io/b@sha256:ab"))
        );
    }

    #[test]
    fn stub_crds_only_for_custom_groups() {
        let objects = [
            json!({"apiVersion": "flagger.app/v1beta1", "kind": "Canary"}),
            json!({"apiVersion": "apps/v1", "kind": "Deployment"}),
            json!({"apiVersion": "v1", "kind": "Service"}),
        ];
        let crds = stub_crds(&objects);
        assert_eq!(crds.len(), 1);
        assert_eq!(
            crds.first().and_then(|crd| crd.pointer("/metadata/name")),
            Some(&json!("canaries.flagger.app"))
        );
    }

    #[test]
    fn gateway_kinds_get_stub_crds_with_their_scope() {
        let scopes: Vec<Value> = ["GatewayClass", "Gateway", "HTTPRoute"]
            .iter()
            .flat_map(|kind| {
                stub_crds(&[json!({"apiVersion": "gateway.networking.k8s.io/v1", "kind": kind})])
            })
            .filter_map(|crd| crd.pointer("/spec/scope").cloned())
            .collect();
        assert_eq!(scopes, ["Cluster", "Namespaced", "Namespaced"]);
    }

    #[test]
    fn namespaced_objects_get_the_release_namespace() {
        let object = in_namespace(
            json!({"kind": "Service", "metadata": {"name": "a"}}),
            "shop",
        );
        let namespace = in_namespace(
            json!({"kind": "Namespace", "metadata": {"name": "a"}}),
            "shop",
        );
        assert_eq!(object.pointer("/metadata/namespace"), Some(&json!("shop")));
        assert_eq!(namespace.pointer("/metadata/namespace"), None);
    }
}
