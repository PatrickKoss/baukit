use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

use super::cluster::Cluster;
use crate::{
    platform::object::{group_of, text},
    policy::{kind_of, plural_of},
};

/// What an object of a kind is for, by which a view decides whether to draw it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KindRole {
    /// An app asks a platform part for something, such as a certificate.
    Request,
    /// Flux delivers something.
    Delivery,
    /// The platform sets itself up.
    Platform,
}

/// Who acts on a kind of custom resource.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KnownKind {
    /// `<namespace>/<account>`, or the account alone when it runs in the namespace of the object.
    pub readers: Vec<String>,
    pub role: KindRole,
    /// The JSON pointer of the outside address that the first reader calls.
    #[serde(default)]
    pub address: Option<String>,
    /// The name of the object starts with the name of its owner, because apps share the namespace.
    #[serde(default)]
    pub named_after_owner: bool,
}

/// Groups of Kubernetes and of k3s, whose own controllers act on them.
const BUILT_IN_GROUPS: [&str; 2] = [".k8s.io", ".cattle.io"];

/// Finds the kind behind the plural name that RBAC uses.
pub struct Plurals {
    kinds: BTreeMap<(String, String), String>,
}

impl Plurals {
    pub fn new(cluster: &Cluster<'_>) -> Self {
        let mut kinds = BTreeMap::new();
        let mut add = |group: &str, plural: String, kind: &str| {
            kinds.insert((group.to_owned(), plural), kind.to_owned());
        };
        for key in cluster.kinds().keys() {
            if let Some((group, kind)) = key.split_once('/') {
                add(group, plural_of(kind), kind);
            }
        }
        for found in &cluster.rendered.objects {
            let kind = kind_of(&found.object);
            add(group_of(&found.object), plural_of(kind), kind);
        }
        for definition in cluster.objects("apiextensions.k8s.io", "CustomResourceDefinition") {
            let field = |pointer| text(definition, pointer).unwrap_or_default();
            let plural = field("/spec/names/plural").to_owned();
            add(field("/spec/group"), plural, field("/spec/names/kind"));
        }
        Self { kinds }
    }

    /// `<group>/<Kind>`, with the plural in place of a kind that nothing names. The core group has
    /// no name, so it is left out.
    pub fn name(&self, group: &str, plural: &str) -> String {
        let key = (group.to_owned(), plural.to_owned());
        let kind = self.kinds.get(&key).map_or(plural, String::as_str);
        if group.is_empty() {
            kind.to_owned()
        } else {
            format!("{group}/{kind}")
        }
    }
}

/// `<group>/<Kind>`.
pub fn kind_key(object: &Value) -> String {
    format!("{}/{}", group_of(object), kind_of(object))
}

/// Whether a controller of Kubernetes itself acts on the kinds of a group.
pub fn is_built_in(group: &str) -> bool {
    !group.contains('.') || BUILT_IN_GROUPS.iter().any(|suffix| group.ends_with(suffix))
}
