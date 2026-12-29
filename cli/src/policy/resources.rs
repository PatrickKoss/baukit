//! A dump of live objects (`kubectl get -o yaml`, or a multi-document stream) as one profile per
//! namespace, so a platform bump can check running tenants against the new policies.

use std::{collections::BTreeMap, fs, path::Path};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use super::render::{Profile, Profiles, documents};

const LIST_SUFFIX: &str = "List";

pub fn profiles(dump: &Path) -> Result<Profiles> {
    let text = fs::read_to_string(dump).with_context(|| format!("reading {}", dump.display()))?;
    let mut by_namespace: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut skipped = 0_usize;
    for object in documents(&text)?.into_iter().flat_map(unwrap_list) {
        let namespace = object
            .pointer("/metadata/namespace")
            .and_then(Value::as_str)
            .filter(|namespace| !namespace.is_empty())
            .map(str::to_owned);
        match namespace {
            Some(namespace) => by_namespace.entry(namespace).or_default().push(object),
            None => skipped += 1,
        }
    }
    if by_namespace.is_empty() {
        bail!("{} holds no namespaced object", dump.display());
    }
    let mut notes = Vec::new();
    if skipped > 0 {
        notes.push(format!(
            "{} has {skipped} objects without a namespace; each namespace is checked as a production tenant",
            dump.display()
        ));
    }
    let profiles = by_namespace
        .into_iter()
        .map(|(namespace, objects)| Profile {
            name: namespace.clone(),
            namespace,
            objects,
            tenant: true,
            rendered: false,
        })
        .collect();
    Ok(Profiles { profiles, notes })
}

/// The items of a `List` (`kind: List` or `kind: DeploymentList`), or the object itself.
pub fn unwrap_list(object: Value) -> Vec<Value> {
    let is_list = object
        .get("kind")
        .and_then(Value::as_str)
        .is_some_and(|kind| kind.ends_with(LIST_SUFFIX));
    match object.get("items") {
        Some(Value::Array(items)) if is_list => items.clone(),
        _ => vec![object],
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn lists_unwrap_and_objects_group_by_namespace() -> Result<()> {
        let dump = tempfile::NamedTempFile::new()?;
        fs::write(
            dump.path(),
            "apiVersion: v1\nkind: List\nitems:\n  - {apiVersion: v1, kind: Service, metadata: {name: a, namespace: shop}}\n  - {apiVersion: v1, kind: Service, metadata: {name: b, namespace: blog}}\n---\napiVersion: v1\nkind: Namespace\nmetadata: {name: shop}\n---\napiVersion: apps/v1\nkind: Deployment\nmetadata: {name: c, namespace: shop}\n",
        )?;
        let found = profiles(dump.path())?;
        let names: Vec<(&str, usize)> = found
            .profiles
            .iter()
            .map(|profile| (profile.name.as_str(), profile.objects.len()))
            .collect();
        assert_eq!(names, [("blog", 1), ("shop", 2)]);
        assert!(found.profiles.iter().all(|profile| profile.tenant));
        assert_eq!(found.notes.len(), 1);
        Ok(())
    }

    #[test]
    fn a_dump_without_namespaced_objects_is_an_error() -> Result<()> {
        let dump = tempfile::NamedTempFile::new()?;
        fs::write(dump.path(), "apiVersion: v1\nkind: List\nitems: []\n")?;
        assert!(profiles(dump.path()).is_err());
        Ok(())
    }

    #[test]
    fn an_object_with_items_that_is_not_a_list_stays_whole() {
        let object = json!({"kind": "ConfigMap", "items": [1]});
        assert_eq!(unwrap_list(object.clone()), [object]);
    }
}
