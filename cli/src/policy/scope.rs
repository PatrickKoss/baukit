//! The names and scopes of rendered objects.

use serde_json::Value;

/// Cluster-scoped kinds of Kubernetes and of the operators the platform installs. `kustomize build`
/// sets no namespace on these.
const CLUSTER_SCOPED: [&str; 24] = [
    "APIService",
    "CSIDriver",
    "ClusterImageCatalog",
    "ClusterIssuer",
    "ClusterPolicy",
    "ClusterRole",
    "ClusterRoleBinding",
    "CustomResourceDefinition",
    "GatewayClass",
    "IngressClass",
    "MutatingAdmissionPolicy",
    "MutatingAdmissionPolicyBinding",
    "MutatingWebhookConfiguration",
    "Namespace",
    "Node",
    "PersistentVolume",
    "PriorityClass",
    "RuntimeClass",
    "StorageClass",
    "ValidatingAdmissionPolicy",
    "ValidatingAdmissionPolicyBinding",
    "ValidatingWebhookConfiguration",
    "VolumeSnapshotClass",
    "VolumeSnapshotContent",
];

pub fn is_cluster_scoped_kind(kind: &str) -> bool {
    CLUSTER_SCOPED.contains(&kind)
}

pub fn is_cluster_scoped(object: &Value) -> bool {
    is_cluster_scoped_kind(kind_of(object))
}

pub fn kind_of(object: &Value) -> &str {
    object
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

pub fn name_of(object: &Value) -> &str {
    object
        .pointer("/metadata/name")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

pub fn namespace_of(object: &Value) -> Option<&str> {
    object
        .pointer("/metadata/namespace")
        .and_then(Value::as_str)
        .filter(|namespace| !namespace.is_empty())
}

pub fn in_namespace(mut object: Value, namespace: &str) -> Value {
    if is_cluster_scoped(&object) {
        return object;
    }
    if let Some(metadata) = object.get_mut("metadata").and_then(Value::as_object_mut) {
        metadata
            .entry("namespace")
            .or_insert_with(|| Value::String(namespace.to_owned()));
    }
    object
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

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
