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

use super::{
    embedded::Policies,
    render::Profile,
    scope::{in_namespace, is_cluster_scoped_kind, kind_of, name_of},
};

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
/// `(plural, kind)` for kinds a policy may list that a render need not contain.
const KNOWN_KINDS: [(&str, &str); 19] = [
    ("clusters", "Cluster"),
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
    ("scheduledbackups", "ScheduledBackup"),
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
    let declared = profile
        .objects
        .iter()
        .find(|object| kind_of(object) == "Namespace" && name_of(object) == namespace);
    let labels = namespace_labels(profile, declared, policies);
    let mut objects = Vec::new();
    if profile.tenant && declared.is_none() {
        objects.push(json!({
            "apiVersion": "v1",
            "kind": "Namespace",
            "metadata": {"name": namespace, "labels": labels},
        }));
    }
    objects.extend(
        profile
            .objects
            .iter()
            .cloned()
            .map(|object| in_namespace(object, namespace)),
    );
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
            "namespaceSelector": [{"name": namespace, "labels": labels}],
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

/// The labels the policies select on: those of the rendered Namespace, over the ones the platform
/// gives a production tenant.
fn namespace_labels(
    profile: &Profile,
    declared: Option<&Value>,
    policies: &Policies,
) -> BTreeMap<String, String> {
    let mut labels = if profile.tenant {
        policies.tenant_labels.clone()
    } else {
        BTreeMap::new()
    };
    let own = declared.and_then(|object| object.pointer("/metadata/labels"));
    for (key, value) in own.and_then(Value::as_object).into_iter().flatten() {
        if let Some(value) = value.as_str() {
            labels.insert(key.clone(), value.to_owned());
        }
    }
    labels
}

/// The bundle checks stand for rules of tenant namespaces, such as their default deny, and their
/// policies select no namespace, so another namespace runs without them. Data needs a backup in any
/// namespace, so the backup check runs on every render.
pub fn apply_args(policies: &Policies, profile: &Profile, files: &ApplyFiles) -> Vec<String> {
    let path = |path: &Path| path.display().to_string();
    let mut args = vec!["apply".to_owned(), path(&policies.cluster_dir)];
    if profile.tenant {
        args.push(path(&policies.bundle_dir));
    }
    if profile.rendered {
        args.push(path(&policies.backup_dir));
    }
    args.extend([
        "--resource".to_owned(),
        path(&files.resources),
        format!("--values-file={}", path(&files.values)),
        format!("--context-file={}", path(&files.context)),
        "--userinfo".to_owned(),
        path(&files.userinfo),
        "--policy-report".to_owned(),
        "--output-format".to_owned(),
        "json".to_owned(),
    ]);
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

fn api_version_of(object: &Value) -> &str {
    object
        .get("apiVersion")
        .and_then(Value::as_str)
        .unwrap_or_default()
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
/// policies only read the fields. A kind in two versions is one CRD, as the API server has it.
fn stub_crds(objects: &[Value]) -> Vec<Value> {
    let mut custom: BTreeMap<(&str, &str), BTreeSet<&str>> = BTreeMap::new();
    for object in objects {
        if let Some((group, version)) = api_version_of(object).rsplit_once('/')
            && !BUILT_IN_GROUPS.contains(&group)
        {
            custom
                .entry((group, kind_of(object)))
                .or_default()
                .insert(version);
        }
    }
    custom
        .into_iter()
        .map(|((group, kind), versions)| {
            let plural = plural_of(kind);
            let scope = if is_cluster_scoped_kind(kind) { "Cluster" } else { "Namespaced" };
            let versions: Vec<Value> = versions
                .iter()
                .enumerate()
                .map(|(index, version)| {
                    json!({
                        "name": version,
                        "served": true,
                        "storage": index == 0,
                        "schema": {"openAPIV3Schema": {"type": "object", "x-kubernetes-preserve-unknown-fields": true}},
                    })
                })
                .collect();
            json!({
                "apiVersion": "apiextensions.k8s.io/v1",
                "kind": "CustomResourceDefinition",
                "metadata": {"name": format!("{plural}.{group}")},
                "spec": {
                    "group": group,
                    "names": {"kind": kind, "listKind": format!("{kind}List"), "plural": plural, "singular": kind.to_lowercase()},
                    "scope": scope,
                    "versions": versions,
                },
            })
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
    fn a_kind_in_two_versions_is_one_stub_crd() {
        let crds = stub_crds(&[
            json!({"apiVersion": "gateway.networking.k8s.io/v1", "kind": "HTTPRoute"}),
            json!({"apiVersion": "gateway.networking.k8s.io/v1beta1", "kind": "HTTPRoute"}),
        ]);
        let versions: Vec<_> = crds
            .iter()
            .filter_map(|crd| crd.pointer("/spec/versions").and_then(Value::as_array))
            .flatten()
            .map(|version| (version["name"].clone(), version["storage"].clone()))
            .collect();
        assert_eq!(crds.len(), 1);
        assert_eq!(
            versions,
            [(json!("v1"), json!(true)), (json!("v1beta1"), json!(false))]
        );
    }
}
