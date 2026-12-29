use super::*;

const RIGHTS: &str = r#"
apiVersion: v1
kind: Namespace
metadata: {name: other-testing, labels: {baukit.dev/tenant: "true"}}
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRole
metadata: {name: writer}
rules: [{apiGroups: [orders.example.dev], resources: [orders, orders/status], verbs: [get, patch]}]
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRole
metadata: {name: watcher}
rules:
  - {apiGroups: [orders.example.dev], resources: ['*'], verbs: [list, watch]}
  - {apiGroups: [batch], resources: [jobs], verbs: [create]}
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRoleBinding
metadata: {name: orders-writes}
roleRef: {kind: ClusterRole, name: writer}
subjects: [{kind: ServiceAccount, name: orders, namespace: orders-testing}]
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRoleBinding
metadata: {name: billing-watches}
roleRef: {kind: ClusterRole, name: watcher}
subjects: [{kind: ServiceAccount, name: billing, namespace: billing-testing}]
"#;

const DELIVERY: &str = r"
apiVersion: kustomize.toolkit.fluxcd.io/v1
kind: Kustomization
metadata: {name: orders, namespace: orders-testing}
spec: {serviceAccountName: deployer}
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRole
metadata: {name: everything}
rules: [{apiGroups: ['*'], resources: ['*'], verbs: ['*']}]
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRoleBinding
metadata: {name: deployer}
roleRef: {kind: ClusterRole, name: everything}
subjects: [{kind: ServiceAccount, name: deployer, namespace: orders-testing}]
";

const ORDER: &str = r"
apiVersion: orders.example.dev/v1
kind: Order
metadata: {name: first, namespace: other-testing}
";

fn requests(manifests: &[&str]) -> Result<Graph> {
    custom_resources(&rendered(manifests)?, &MapConfig::built_in()?, "example")
}

/// Every arrow with the kind it goes through and the types of its evidence.
fn arrows(graph: &Graph) -> Vec<String> {
    graph
        .edges()
        .map(|edge| {
            let kinds: BTreeSet<String> = edge
                .evidence
                .iter()
                .map(|evidence| format!("{:?}", evidence.kind))
                .collect();
            let via: Vec<&str> = edge.via.iter().map(String::as_str).collect();
            let kinds: Vec<String> = kinds.into_iter().collect();
            format!(
                "{} -> {} {} {}",
                edge.from,
                edge.to,
                via.join(","),
                kinds.join(",")
            )
        })
        .collect()
}

#[test]
fn an_app_that_may_write_what_another_may_watch_leads_to_it() -> Result<()> {
    assert_eq!(
        arrows(&requests(&[APPS, RIGHTS])?),
        [
            "app/billing -> platform/kubernetes batch/jobs Rbac",
            "app/orders -> app/billing orders.example.dev/orders Rbac",
        ]
    );
    assert_eq!(
        arrows(&requests(&[APPS, RIGHTS, ORDER])?),
        [
            "app/billing -> platform/kubernetes batch/jobs Rbac",
            "app/orders -> app/billing orders.example.dev/Order Rbac",
            "app/other -> app/billing orders.example.dev/Order Manifest",
        ]
    );
    Ok(())
}

#[test]
fn the_account_that_flux_deploys_with_is_no_caller() -> Result<()> {
    let graph = requests(&[APPS, RIGHTS, DELIVERY])?;
    assert!(
        arrows(&graph)
            .iter()
            .all(|arrow| !arrow.starts_with("app/orders -> platform/"))
    );
    assert!(has_gap(&graph, "nothing of `flux-system/"));
    Ok(())
}

#[test]
fn a_kind_that_nobody_reads_is_an_error() -> Result<()> {
    let error = requests(&[APPS, ORDER])
        .err()
        .context("the kind counts as known")?;
    assert!(
        error
            .to_string()
            .contains("orders.example.dev/Order: Order/other-testing/first in apps"),
        "{error}"
    );
    Ok(())
}

#[test]
fn an_object_in_a_shared_namespace_belongs_to_the_app_it_is_named_after() -> Result<()> {
    let databases = r"
apiVersion: postgresql.cnpg.io/v1
kind: Database
metadata: {name: orders-app, namespace: postgres}
---
apiVersion: postgresql.cnpg.io/v1
kind: Database
metadata: {name: reports, namespace: postgres}
";
    assert_eq!(
        arrows(&requests(&[APPS, databases])?),
        ["app/orders -> platform/postgres postgresql.cnpg.io/Database Manifest"]
    );
    Ok(())
}
