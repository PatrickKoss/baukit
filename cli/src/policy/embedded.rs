use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use include_dir::{Dir, include_dir};
use regex::Regex;
use serde_json::Value;

use super::report::Mode;

static CLUSTER_POLICIES: Dir<'_> =
    include_dir!("$CARGO_MANIFEST_DIR/../deploy/platform/kyverno-policies/policies");
static BUNDLE_POLICIES: Dir<'_> =
    include_dir!("$CARGO_MANIFEST_DIR/../deploy/platform/lint/ci-policies/bundle");
const TENANT_COMPONENT: &str =
    include_str!("../../../deploy/platform/components/tenant/kustomization.yaml");
/// Policies that read cluster state no render carries: the registry allowlist ConfigMap and
/// image signatures. Admission still runs them.
const CLUSTER_STATE_MARKERS: [&str; 2] = ["resource.Get(", "kind: ImageValidatingPolicy"];
const BACKUP_POLICY: &str = "bundle-backup";
const ENVIRONMENT_LABEL: (&str, &str) = ("baukit.dev/environment", "production");

#[derive(Debug)]
pub struct Policies {
    pub cluster_dir: PathBuf,
    pub bundle_dir: PathBuf,
    /// The bundle check that also runs on namespaces that are no tenants.
    pub backup_dir: PathBuf,
    pub modes: BTreeMap<String, Mode>,
    pub skipped: Vec<String>,
    /// `(apiVersion, plural)` of every `resource.List` call, which needs a stand-in object.
    pub listed: BTreeSet<(String, String)>,
    pub tenant_labels: BTreeMap<String, String>,
}

pub fn write_policies(work: &Path) -> Result<Policies> {
    let cluster_dir = work.join("policies/cluster");
    let bundle_dir = work.join("policies/bundle");
    let backup_dir = work.join("policies/backup");
    for dir in [&cluster_dir, &bundle_dir, &backup_dir] {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let list_call = Regex::new(r#"resource\.List\(\s*"([^"]+)",\s*"([^"]+)""#)?;
    let mut policies = Policies {
        cluster_dir,
        bundle_dir,
        backup_dir,
        modes: BTreeMap::new(),
        skipped: Vec::new(),
        listed: BTreeSet::new(),
        tenant_labels: tenant_labels(TENANT_COMPONENT)?,
    };
    let sources = [(&CLUSTER_POLICIES, false), (&BUNDLE_POLICIES, true)];
    for (source, bundle) in sources {
        for file in source.files() {
            let name = file.path().to_string_lossy().into_owned();
            let text = file
                .contents_utf8()
                .with_context(|| format!("embedded policy {name} is not UTF-8"))?;
            let policy: Value = serde_yaml_ng::from_str(text)
                .with_context(|| format!("parsing embedded policy {name}"))?;
            let policy_name = policy
                .pointer("/metadata/name")
                .and_then(Value::as_str)
                .with_context(|| format!("embedded policy {name} has no metadata.name"))?
                .to_owned();
            if !bundle
                && CLUSTER_STATE_MARKERS
                    .iter()
                    .any(|marker| text.contains(marker))
            {
                policies.skipped.push(policy_name);
                continue;
            }
            for call in list_call.captures_iter(text) {
                if let (Some(api), Some(plural)) = (call.get(1), call.get(2)) {
                    policies
                        .listed
                        .insert((api.as_str().to_owned(), plural.as_str().to_owned()));
                }
            }
            let mode = if bundle {
                Mode::Bundle
            } else {
                Mode::of(&policy)
            };
            let dir = match (bundle, policy_name.as_str()) {
                (true, BACKUP_POLICY) => &policies.backup_dir,
                (true, _) => &policies.bundle_dir,
                (false, _) => &policies.cluster_dir,
            };
            let target = dir.join(&name);
            fs::write(&target, text).with_context(|| format!("writing {}", target.display()))?;
            policies.modes.insert(policy_name, mode);
        }
    }
    Ok(policies)
}

fn tenant_labels(component: &str) -> Result<BTreeMap<String, String>> {
    let component: Value =
        serde_yaml_ng::from_str(component).context("parsing the tenant component")?;
    let patches = component
        .get("patches")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut labels = BTreeMap::new();
    for patch in patches {
        let Some(text) = patch.get("patch").and_then(Value::as_str) else {
            continue;
        };
        let object: Value =
            serde_yaml_ng::from_str(text).context("parsing a tenant component patch")?;
        if object.get("kind").and_then(Value::as_str) != Some("Namespace") {
            continue;
        }
        if let Some(found) = object
            .pointer("/metadata/labels")
            .and_then(Value::as_object)
        {
            for (key, value) in found {
                if let Some(value) = value.as_str() {
                    labels.insert(key.clone(), value.to_owned());
                }
            }
        }
    }
    if labels.get("baukit.dev/tenant").map(String::as_str) != Some("true") {
        anyhow::bail!("the embedded tenant component does not label the tenant namespace");
    }
    labels.insert(
        ENVIRONMENT_LABEL.0.to_owned(),
        ENVIRONMENT_LABEL.1.to_owned(),
    );
    Ok(labels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_every_bundle_policy_and_skips_cluster_state_policies() -> Result<()> {
        let work = tempfile::tempdir()?;
        let policies = write_policies(work.path())?;
        for name in [
            "bundle-backup",
            "bundle-pdb-for-replicated",
            "bundle-workload-netpol",
            "bundle-service-selector",
            "bundle-hpa-target",
        ] {
            assert_eq!(policies.modes.get(name), Some(&Mode::Bundle), "{name}");
        }
        assert!(
            policies
                .skipped
                .contains(&"restrict-image-registries-tenants".to_owned())
        );
        assert!(
            policies
                .skipped
                .contains(&"verify-baukit-images".to_owned())
        );
        assert!(!policies.modes.contains_key("verify-baukit-images"));
        assert!(
            policies
                .listed
                .contains(&("policy/v1".to_owned(), "poddisruptionbudgets".to_owned()))
        );
        assert_eq!(
            policies
                .tenant_labels
                .get("baukit.dev/tenant")
                .map(String::as_str),
            Some("true")
        );
        Ok(())
    }

    #[test]
    fn tenant_component_without_the_tenant_label_is_an_error() {
        let component = "patches:\n  - patch: |-\n      kind: Namespace\n      metadata:\n        labels: {a: b}\n";
        assert!(tenant_labels(component).is_err());
    }
}
