use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};

use super::*;
use crate::{
    platform::{
        graph::Edge,
        lock::Lock,
        render::{AppFiles, Origin, RenderedObject},
    },
    policy::documents,
};

mod custom_resources;

const APPS: &str = r#"
apiVersion: v1
kind: Namespace
metadata: {name: orders-testing, labels: {baukit.dev/tenant: "true"}}
---
apiVersion: v1
kind: Namespace
metadata: {name: billing-testing, labels: {baukit.dev/tenant: "true"}}
---
apiVersion: v1
kind: Service
metadata: {name: billing, namespace: billing-testing, labels: {metrics: "true"}}
spec:
  clusterIP: 192.0.2.10
  selector: {app: billing}
  ports: [{name: http, port: 80, targetPort: web}]
---
apiVersion: apps/v1
kind: Deployment
metadata: {name: billing, namespace: billing-testing}
spec:
  template:
    metadata: {labels: {app: billing, app.kubernetes.io/component: api}}
    spec: {containers: [{name: api, ports: [{name: web, containerPort: 8080}]}]}
"#;

fn rendered(manifests: &[&str]) -> Result<Rendered> {
    let mut objects = Vec::new();
    for text in manifests {
        for object in documents(text)? {
            objects.push(RenderedObject {
                object,
                origin: Origin {
                    repository: None,
                    path: "apps".to_owned(),
                    file: None,
                    release: None,
                },
            });
        }
    }
    Ok(Rendered {
        objects,
        apps: BTreeMap::new(),
        gaps: BTreeSet::new(),
        lock: Lock::default(),
    })
}

fn map(manifests: &[&str]) -> Result<Graph> {
    direct_calls(&rendered(manifests)?, &MapConfig::built_in()?, "example")
}

/// A Deployment `orders` whose container has the fields in `container`.
fn orders(container: &str) -> String {
    format!(
        r"
apiVersion: apps/v1
kind: Deployment
metadata: {{name: orders, namespace: orders-testing}}
spec:
  template:
    metadata: {{labels: {{app: orders, example/cache-client: 'true'}}}}
    spec:
      volumes: [{{name: config, configMap: {{name: orders-config}}}}]
      containers: [{{name: api, {container}}}]
"
    )
}

fn line(edge: &Edge) -> String {
    let port = edge
        .port
        .map_or_else(String::new, |port| format!(":{port}"));
    format!("{} -> {} {}{port}", edge.from, edge.to, edge.protocol)
}

fn lines(graph: &Graph) -> Vec<String> {
    graph.edges().map(line).collect()
}

fn has_gap(graph: &Graph, part: &str) -> bool {
    graph.gaps().any(|gap| gap.contains(part))
}

#[test]
fn an_address_leads_to_the_port_of_the_pod() -> Result<()> {
    for address in [
        "http://billing.billing-testing.svc",
        "http://billing.billing-testing.svc.cluster.local:80/v1",
        "billing.billing-testing:80",
    ] {
        let graph = map(&[
            APPS,
            &orders(&format!("env: [{{name: BILLING_URL, value: '{address}'}}]")),
        ])?;
        assert_eq!(
            lines(&graph),
            ["app/orders -> app/billing http:8080"],
            "{address}"
        );
    }
    Ok(())
}

#[test]
fn a_mounted_file_and_an_imported_config_map_hold_addresses() -> Result<()> {
    let config = r"
apiVersion: v1
kind: ConfigMap
metadata: {name: orders-config, namespace: orders-testing}
data:
  app.yaml: |
    billing:
      # http://unused.example
      url: http://billing.billing-testing.svc
";
    let mounted = map(&[APPS, config, &orders("image: orders")])?;
    let edge = mounted.edges().next().context("no edge")?;
    let evidence = edge.evidence.first().context("no evidence")?;
    assert_eq!(line(edge), "app/orders -> app/billing http:8080");
    assert_eq!(
        (evidence.object.as_deref(), evidence.detail.as_deref()),
        (
            Some("ConfigMap/orders-testing/orders-config"),
            Some("billing.url")
        )
    );

    let imported = config
        .replace("orders-config", "orders-env")
        .replace("  app.yaml: |\n    billing:\n", "")
        .replace("      # http://unused.example\n", "")
        .replace("      url:", "  BILLING_URL:");
    let container = orders("envFrom: [{configMapRef: {name: orders-env}}]");
    assert_eq!(
        lines(&map(&[APPS, &imported, &container])?),
        ["app/orders -> app/billing http:8080"]
    );
    Ok(())
}

#[test]
fn an_address_without_a_service_leads_to_its_namespace_and_is_a_gap() -> Result<()> {
    let graph = map(&[
        APPS,
        &orders("env: [{name: HUB_URL, value: 'http://hub.billing-testing.svc'}]"),
    ])?;
    assert_eq!(lines(&graph), ["app/orders -> app/billing http"]);
    assert!(has_gap(
        &graph,
        "app/orders calls the Service billing-testing/hub by HUB_URL"
    ));

    let unknown = map(&[
        APPS,
        &orders("env: [{name: HUB_URL, value: 'http://hub.elsewhere.svc'}]"),
    ])?;
    assert!(lines(&unknown).is_empty());
    assert!(has_gap(&unknown, "the Service elsewhere/hub"));
    Ok(())
}

#[test]
fn a_host_whose_pods_are_not_rendered_is_no_outside_service() -> Result<()> {
    let route = r"
apiVersion: gateway.networking.k8s.io/v1
kind: HTTPRoute
metadata: {name: web, namespace: billing-testing}
spec:
  parentRefs: [{name: main, namespace: gateway}]
  hostnames: [billing.example]
  rules: [{backendRefs: [{name: web, port: 80}]}]
---
apiVersion: v1
kind: Namespace
metadata: {name: gateway}
";
    let graph = map(&[
        APPS,
        route,
        &orders("env: [{name: BILLING_URL, value: 'https://billing.example/v1'}]"),
    ])?;
    assert_eq!(
        lines(&graph),
        [
            "app/orders -> app/billing https",
            "platform/gateway -> app/billing http"
        ]
    );
    assert!(has_gap(&graph, "the Service billing-testing/web"));
    Ok(())
}

#[test]
fn a_host_of_a_gateway_without_a_route_is_a_gap() -> Result<()> {
    let gateway = r"
apiVersion: gateway.networking.k8s.io/v1
kind: Gateway
metadata: {name: main, namespace: gateway}
spec: {listeners: [{hostname: billing.example}, {hostname: '*.apps.example'}]}
";
    for host in ["billing.example", "hub.apps.example"] {
        let call = orders(&format!(
            "env: [{{name: PEER_URL, value: 'https://{host}'}}]"
        ));
        let graph = map(&[APPS, gateway, &call])?;
        assert!(lines(&graph).is_empty(), "{host}");
        assert!(has_gap(
            &graph,
            &format!("app/orders calls {host} by PEER_URL")
        ));
    }
    Ok(())
}

#[test]
fn a_database_host_without_a_scheme_has_the_port_of_the_database() -> Result<()> {
    let database = r"
apiVersion: postgresql.cnpg.io/v1
kind: Cluster
metadata: {name: main, namespace: postgres}
";
    let graph = map(&[
        APPS,
        database,
        &orders("env: [{name: PGHOST, value: main-rw.postgres.svc}]"),
    ])?;
    assert_eq!(
        lines(&graph),
        ["app/orders -> platform/postgres postgresql:5432"]
    );
    Ok(())
}

#[test]
fn an_outside_address_names_its_host_and_no_credentials() -> Result<()> {
    let value = "https://user:marker-value@api.mail.example/v1?key=marker-value";
    let graph = map(&[
        APPS,
        &orders(&format!("env: [{{name: MAIL_URL, value: '{value}'}}]")),
    ])?;
    let edge = graph.edges().next().context("no edge")?;
    let external = edge.external.as_ref().context("not external")?;
    assert_eq!(edge.port, Some(443));
    assert_eq!(
        external.hosts,
        BTreeSet::from(["api.mail.example".to_owned()])
    );
    assert!(!graph.to_json()?.contains("marker-value"));
    Ok(())
}

const EGRESS: &str = r"
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata: {name: calls, namespace: orders-testing}
spec:
  podSelector: {}
  policyTypes: [Egress]
  egress:
    - to: [{namespaceSelector: {matchLabels: {kubernetes.io/metadata.name: billing-testing}}}]
      ports: [{port: 8080}, {port: 53, protocol: UDP}]
";
const INGRESS: &str = r"
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata: {name: callers, namespace: billing-testing}
spec:
  podSelector: {matchLabels: {app: billing}}
  policyTypes: [Ingress]
  ingress:
    - from: [{namespaceSelector: {}, podSelector: {matchLabels: {app: orders}}}]
      ports: [{port: web}]
";

#[test]
fn a_call_is_allowed_when_both_sides_permit_it() -> Result<()> {
    let caller = orders("image: orders");
    let allowed = ["app/orders -> app/billing tcp:8080"];
    assert_eq!(lines(&map(&[APPS, &caller, EGRESS, INGRESS])?), allowed);
    let graph = map(&[APPS, &caller, EGRESS])?;
    assert_eq!(lines(&graph), allowed);
    assert!(has_gap(
        &graph,
        "no network policy limits who may call api in billing-testing"
    ));

    let other_port = INGRESS.replace("port: web", "port: 9090");
    assert!(lines(&map(&[APPS, &caller, EGRESS, &other_port])?).is_empty());
    let other_pod = INGRESS.replace("app: orders", "app: reports");
    assert!(lines(&map(&[APPS, &caller, EGRESS, &other_pod])?).is_empty());
    let range = EGRESS.replace("{port: 8080}", "{port: 8000, endPort: 8100}");
    assert_eq!(lines(&map(&[APPS, &caller, &range, INGRESS])?), allowed);
    let by_address = EGRESS.replace(
        "{namespaceSelector: {matchLabels: {kubernetes.io/metadata.name: billing-testing}}}",
        "{ipBlock: {cidr: 192.0.2.10/32}}",
    );
    assert_eq!(
        lines(&map(&[APPS, &caller, &by_address, INGRESS])?),
        allowed
    );
    Ok(())
}

#[test]
fn a_client_label_and_a_monitor_are_calls() -> Result<()> {
    let labelled = INGRESS
        .replace("app: orders", "example/cache-client: 'true'")
        .replace("port: web", "port: 6379");
    assert_eq!(
        lines(&map(&[APPS, &orders("image: orders"), &labelled])?),
        [
            "app/orders -> app/billing redis:6379",
            "app/orders -> app/billing tcp:6379"
        ]
    );

    let monitor = r"
apiVersion: monitoring.coreos.com/v1
kind: ServiceMonitor
metadata: {name: apps, namespace: observability}
spec:
  namespaceSelector: {any: true}
  selector: {matchLabels: {metrics: 'true'}}
  endpoints: [{port: http}]
";
    let without_reader = map(&[APPS, monitor])?;
    assert!(lines(&without_reader).is_empty());
    assert!(has_gap(&without_reader, "no Prometheus is rendered"));
    let reader = r"
apiVersion: monitoring.coreos.com/v1
kind: Prometheus
metadata: {name: main, namespace: observability}
";
    assert_eq!(
        lines(&map(&[APPS, monitor, reader])?),
        ["platform/observability -> app/billing http:8080"]
    );
    Ok(())
}

#[test]
fn a_config_key_finds_the_app_that_an_inventory_entry_means() -> Result<()> {
    let mut rendered = rendered(&[
        APPS,
        &orders("env: [{name: ORDERS__BILLING__URL, value: 'http://billing.billing-testing.svc'}]"),
    ])?;
    for found in &mut rendered.objects {
        let namespace = crate::policy::namespace_of(&found.object).unwrap_or_default();
        if namespace == "orders-testing" {
            found.origin.repository = Some("git.example/acme/orders".to_owned());
        }
    }
    let inventory = r#"
[processing]
controller = "Acme"
contact = "privacy@acme.example"
data_subjects = "customers"

[egress.billing]
recipient = "the app that writes invoices"
role = "own-infrastructure"
purpose = "write invoices"
location = "EU"
config = "billing.url"
"#;
    let files = AppFiles {
        name: Some("orders".to_owned()),
        inventory: Some(toml::from_str(inventory)?),
    };
    rendered
        .apps
        .insert("git.example/acme/orders".to_owned(), files);
    let graph = direct_calls(&rendered, &MapConfig::built_in()?, "example")?;
    assert_eq!(lines(&graph), ["app/orders -> app/billing http:8080"]);
    let edge = graph.edges().next().context("no edge")?;
    assert!(
        edge.evidence
            .iter()
            .any(|found| found.file.as_deref() == Some("orders/data-inventory.toml"))
    );
    assert!(!has_gap(&graph, "[egress.billing]"));
    Ok(())
}

#[test]
fn an_external_name_service_leads_to_its_target_host() -> Result<()> {
    let service = r"
apiVersion: v1
kind: Service
metadata: {name: vendor, namespace: orders-testing}
spec:
  type: ExternalName
  externalName: api.vendor.example
";
    let graph = map(&[
        APPS,
        service,
        &orders("env: [{name: VENDOR_URL, value: 'https://vendor.orders-testing.svc'}]"),
    ])?;
    assert_eq!(
        lines(&graph),
        ["app/orders -> external/host:api.vendor.example https:443"]
    );
    let inside = map(&[
        APPS,
        &service.replace(
            "api.vendor.example",
            "billing.billing-testing.svc.cluster.local.",
        ),
        &orders("env: [{name: VENDOR_URL, value: 'http://vendor.orders-testing.svc'}]"),
    ])?;
    assert_eq!(lines(&inside), ["app/orders -> app/billing http:8080"]);
    let incomplete = r"
apiVersion: v1
kind: Service
metadata: {name: broken, namespace: orders-testing}
spec:
  type: ExternalName
";
    let broken = map(&[APPS, incomplete])?;
    assert!(has_gap(
        &broken,
        "Service orders-testing/broken has type ExternalName without externalName"
    ));
    Ok(())
}

#[test]
fn a_policy_for_a_namespace_that_is_not_rendered_is_a_gap() -> Result<()> {
    let caller = orders("image: orders");
    let gap = "NetworkPolicy/orders-testing/calls has a namespaceSelector that matches no rendered namespace";
    assert!(!has_gap(&map(&[APPS, &caller, EGRESS])?, gap));
    let missing = EGRESS.replace("billing-testing", "missing-namespace");
    assert!(has_gap(&map(&[APPS, &caller, &missing])?, gap));
    Ok(())
}
