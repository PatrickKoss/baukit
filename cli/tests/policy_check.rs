//! `baukit policy check` on a generated product, with the pinned helm, kustomize and kyverno from
//! `scripts/install-deploy-tools.sh` (the `cli-policy-tests` gate step installs them).
#![cfg(test)]
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};
use baukit_cli::{AuthProvider, Component, Components, NewOptions, QualityProfile, generate_new};

const TOOLS: [&str; 3] = ["helm", "kustomize", "kyverno"];

fn baukit_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn tools_path() -> Result<String> {
    let tools =
        env::var_os("BAUKIT_TOOLS_DIR").map_or_else(|| baukit_root().join(".tools"), PathBuf::from);
    let bin = tools.join("bin");
    for tool in TOOLS {
        ensure!(
            bin.join(tool).is_file(),
            "{} has no {tool}; run scripts/install-deploy-tools.sh --only helm,kustomize,kyverno",
            bin.display()
        );
    }
    let path = env::var_os("PATH").unwrap_or_default();
    let joined = env::join_paths([bin].into_iter().chain(env::split_paths(&path)))?;
    joined
        .into_string()
        .map_err(|_| anyhow::anyhow!("PATH is not UTF-8"))
}

fn platform_product(parent: &Path) -> Result<PathBuf> {
    generate_new(&NewOptions {
        name: "policy-app".to_owned(),
        directory: parent.to_path_buf(),
        components: Components::from([
            Component::Backend,
            Component::Worker,
            Component::Web,
            Component::Platform,
        ]),
        auth: Some(AuthProvider::Oidc),
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: None,
        port_offset: 0,
        quality: QualityProfile::Standard,
        issued_on: None,
    })
}

fn policy_check(product: &Path, baukit: &Path) -> Result<(Option<i32>, String)> {
    let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(["policy", "check", "--root"])
        .arg(product)
        .arg("--baukit-root")
        .arg(baukit)
        .env("PATH", tools_path()?)
        .env_remove("BAUKIT_ROOT")
        .output()
        .context("running baukit policy check")?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok((output.status.code(), text))
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

#[test]
fn policy_check_generated_platform_product_passes() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let product = platform_product(parent.path())?;
    let (code, output) = policy_check(&product, &baukit_root())?;
    assert_eq!(code, Some(0), "{output}");
    for profile in ["values", "production", "testing"] {
        assert!(
            output.contains(&format!("policy check: {profile} passed ")),
            "{output}"
        );
    }
    assert!(output.contains("policy check: 3 renders pass"), "{output}");
    assert!(!output.contains("FAIL "), "{output}");
    Ok(())
}

#[test]
fn policy_check_replicated_production_without_a_pdb_fails() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let product = platform_product(parent.path())?;
    let baukit = tempfile::tempdir()?;
    let chart = baukit.path().join("deploy/chart/baukit-app");
    copy_dir(&baukit_root().join("deploy/chart/baukit-app"), &chart)?;
    fs::remove_file(chart.join("templates/pdb.yaml"))?;
    let (code, output) = policy_check(&product, baukit.path())?;
    assert_eq!(code, Some(1), "{output}");
    let mut pdb_failures: Vec<&str> = output
        .lines()
        .filter_map(|line| {
            line.strip_prefix("FAIL production: bundle-pdb-for-replicated: Deployment/")
        })
        .filter_map(|rest| rest.split(':').next())
        .collect();
    pdb_failures.sort_unstable();
    assert_eq!(
        pdb_failures,
        [
            "policy-app-production/policy-app-api",
            "policy-app-production/policy-app-web",
            "policy-app-production/policy-app-worker",
        ],
        "{output}"
    );
    assert!(
        !output.contains("FAIL testing: bundle-pdb-for-replicated"),
        "one replica needs no PDB: {output}"
    );
    Ok(())
}

#[test]
fn policy_check_values_without_network_policies_fail() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let product = platform_product(parent.path())?;
    let values = product.join("deploy/values.yaml");
    let text = fs::read_to_string(&values)?;
    fs::write(
        &values,
        format!("{text}\nnetworkPolicy:\n  enabled: false\n"),
    )?;
    let (code, output) = policy_check(&product, &baukit_root())?;
    assert_eq!(code, Some(1), "{output}");
    assert!(
        output.contains(
            "FAIL values: bundle-workload-netpol: Deployment/product/policy-app-baukit-app-api"
        ),
        "{output}"
    );
    assert!(!output.contains("FAIL production: "), "{output}");
    Ok(())
}

#[test]
fn policy_check_product_without_a_deployment_is_skipped() -> Result<()> {
    let product = tempfile::tempdir()?;
    let (code, output) = policy_check(product.path(), &baukit_root())?;
    assert_eq!(code, Some(0), "{output}");
    assert!(
        output.contains(
            "skipped, the product has no deploy/values.yaml and no overlay under deploy/gitops"
        ),
        "{output}"
    );
    Ok(())
}

#[test]
fn policy_check_missing_baukit_root_is_a_setup_error() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let product = platform_product(parent.path())?;
    let (code, output) = policy_check(&product, parent.path())?;
    assert_eq!(code, Some(2), "{output}");
    assert!(
        output.contains("has no deploy/chart/baukit-app/Chart.yaml"),
        "{output}"
    );
    Ok(())
}

fn run_baukit(args: &[&str], product: &Path) -> Result<(Option<i32>, String)> {
    let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(args)
        .current_dir(product)
        .env("PATH", tools_path()?)
        .env("BAUKIT_ROOT", baukit_root())
        .output()
        .context("running baukit")?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok((output.status.code(), text))
}

fn append(path: &Path, text: &str) -> Result<()> {
    let existing = fs::read_to_string(path)?;
    fs::write(path, format!("{existing}{text}"))?;
    Ok(())
}

#[test]
fn policy_check_umbrella_chart_renders_the_aliased_subtree() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let product = platform_product(parent.path())?;
    let values = product.join("deploy/values.yaml");
    let indented: String = fs::read_to_string(&values)?
        .lines()
        .map(|line| format!("  {line}\n"))
        .collect();
    fs::write(
        &values,
        format!("redis:\n  enabled: true\napplication:\n{indented}"),
    )?;
    fs::write(
        product.join("deploy/Chart.yaml"),
        "apiVersion: v2\nname: umbrella\nversion: 0.1.0\ndependencies:\n  - name: redis\n    version: 1.0.0\n  - name: baukit-app\n    alias: application\n    version: 0.1.0\n",
    )?;
    let (code, output) = policy_check(&product, &baukit_root())?;
    assert_eq!(code, Some(0), "{output}");
    assert!(
        output
            .contains("note: deploy/values.yaml renders baukit-app from its `application` values"),
        "{output}"
    );
    assert!(output.contains("policy check: 3 renders pass"), "{output}");
    Ok(())
}

#[test]
fn policy_check_declared_sibling_values_pass_and_undeclared_ones_fail() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let product = platform_product(parent.path())?;
    append(&product.join("deploy/values.yaml"), "suite:\n  peers: {}\n")?;
    let (code, output) = policy_check(&product, &baukit_root())?;
    assert_eq!(code, Some(2), "{output}");
    assert!(
        output.contains("additional properties 'suite' not allowed"),
        "{output}"
    );
    append(
        &product.join("baukit-check.toml"),
        "\n[policy]\nsibling-values = [\"suite\"]\n",
    )?;
    let (code, output) = policy_check(&product, &baukit_root())?;
    assert_eq!(code, Some(0), "{output}");
    assert!(output.contains("sibling charts under suite,"), "{output}");
    Ok(())
}

#[test]
fn policy_check_sibling_chart_directories_own_their_keys_and_typos_still_fail() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let product = platform_product(parent.path())?;
    for chart in ["executor-chart", "inventory-chart"] {
        fs::create_dir_all(product.join("deploy").join(chart).join("templates"))?;
    }
    let values = product.join("deploy/values.yaml");
    append(
        &values,
        "executor:\n  enabled: true\ninventory:\n  enabled: true\n",
    )?;
    let (code, output) = policy_check(&product, &baukit_root())?;
    assert_eq!(code, Some(0), "{output}");
    assert!(
        output.contains("sibling charts under executor, inventory,"),
        "{output}"
    );
    append(&values, "executr:\n  enabled: true\n")?;
    let (code, output) = policy_check(&product, &baukit_root())?;
    assert_eq!(code, Some(2), "{output}");
    assert!(
        output.contains("additional properties 'executr' not allowed"),
        "{output}"
    );
    Ok(())
}

const KUSTOMIZATION: &str = "apiVersion: kustomize.config.k8s.io/v1beta1\nkind: Kustomization\nresources:\n  - objects.yaml\n";
const PINNED_IMAGE: &str = "registry.test/broker:1.0.0@sha256:0000000000000000000000000000000000000000000000000000000000000000";

/// A NetworkPolicy and a Deployment that every tenant policy admits, in namespace `shop`.
const PLAIN_WORKLOAD: &str = r#"---
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata: {name: broker, namespace: shop}
spec:
  podSelector: {matchLabels: {app.kubernetes.io/name: broker}}
  policyTypes: [Ingress]
  ingress:
    - from: [{podSelector: {matchLabels: {app.kubernetes.io/name: api}}}]
      ports: [{port: 8080}]
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: broker
  namespace: shop
  labels: &labels
    app.kubernetes.io/name: broker
    app.kubernetes.io/part-of: shop
    baukit.dev/process: broker
spec:
  replicas: 1
  revisionHistoryLimit: 3
  strategy: {type: RollingUpdate, rollingUpdate: {maxSurge: 1, maxUnavailable: 0}}
  selector: {matchLabels: {app.kubernetes.io/name: broker}}
  template:
    metadata: {labels: *labels}
    spec:
      automountServiceAccountToken: false
      priorityClassName: tenant-standard
      terminationGracePeriodSeconds: 30
      securityContext: {runAsNonRoot: true, runAsUser: 65532, seccompProfile: {type: RuntimeDefault}}
      containers:
        - name: broker
          image: registry.test/broker:1.0.0@sha256:0000000000000000000000000000000000000000000000000000000000000000
          ports: [{containerPort: 8080, name: http}]
          resources:
            requests: {cpu: 50m, memory: 64Mi, ephemeral-storage: 64Mi}
            limits: {memory: 64Mi, ephemeral-storage: 64Mi}
          securityContext:
            allowPrivilegeEscalation: false
            readOnlyRootFilesystem: true
            capabilities: {drop: [ALL]}
          startupProbe: {httpGet: {path: /livez, port: 8080}}
          livenessProbe: {httpGet: {path: /livez, port: 8080}}
          readinessProbe: {httpGet: {path: /readyz, port: 8080}}
          lifecycle: {preStop: {sleep: {seconds: 5}}}
"#;

/// A product whose only deployment is the overlay `testing` with these plain manifests.
fn plain_product(objects: &str) -> Result<tempfile::TempDir> {
    let product = tempfile::tempdir()?;
    let overlay = product.path().join("deploy/gitops/testing");
    fs::create_dir_all(&overlay)?;
    fs::write(overlay.join("kustomization.yaml"), KUSTOMIZATION)?;
    fs::write(overlay.join("objects.yaml"), objects)?;
    Ok(product)
}

#[test]
fn policy_check_plain_overlay_passes_and_a_missing_digest_fails() -> Result<()> {
    let product = plain_product(PLAIN_WORKLOAD)?;
    let (code, output) = run_baukit(&["check", "policy"], product.path())?;
    assert_eq!(code, Some(0), "{output}");
    assert!(
        output.contains("no Namespace object says whether shop is a tenant"),
        "{output}"
    );

    let floating = PLAIN_WORKLOAD.replace(PINNED_IMAGE, "registry.test/broker:1.0.0");
    let product = plain_product(&floating)?;
    let (code, output) = run_baukit(&["check", "policy"], product.path())?;
    assert_eq!(code, Some(1), "{output}");
    assert!(
        output
            .contains("deploy/gitops: FAIL testing: require-image-digest: Deployment/shop/broker"),
        "{output}"
    );
    Ok(())
}

#[test]
fn policy_check_plain_objects_next_to_a_release_share_its_bundle() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let product = platform_product(parent.path())?;
    let overlay = product.join("deploy/gitops/testing");
    let kustomization = overlay.join("kustomization.yaml");
    let text = fs::read_to_string(&kustomization)?;
    fs::write(
        &kustomization,
        text.replacen("resources:\n", "resources:\n  - broker.yaml\n", 1),
    )?;
    let service = "---\napiVersion: v1\nkind: Service\nmetadata: {name: worker-alias}\nspec:\n  selector: {baukit.dev/process: worker}\n  ports: [{port: 9090}]\n";
    fs::write(
        overlay.join("broker.yaml"),
        format!("{PLAIN_WORKLOAD}{service}"),
    )?;
    let (code, output) = policy_check(&product, &baukit_root())?;
    assert_eq!(
        code,
        Some(0),
        "the Service selects a workload of the chart: {output}"
    );

    let (_, workload) = PLAIN_WORKLOAD
        .split_once("---\napiVersion: apps/v1")
        .context("the fixture holds a Deployment")?;
    fs::write(
        overlay.join("broker.yaml"),
        format!("apiVersion: apps/v1{workload}"),
    )?;
    let (code, output) = policy_check(&product, &baukit_root())?;
    assert_eq!(code, Some(1), "{output}");
    assert!(
        output
            .contains("FAIL testing: bundle-workload-netpol: Deployment/policy-app-testing/broker"),
        "{output}"
    );
    Ok(())
}

#[test]
fn policy_check_unknown_kinds_and_encrypted_secrets_break_nothing() -> Result<()> {
    let product = plain_product(&format!(
        "{PLAIN_WORKLOAD}---\napiVersion: shop.test/v1\nkind: ImagePins\nmetadata: {{name: pins, namespace: shop}}\nimages: [a]\n---\napiVersion: v1\nkind: Secret\nmetadata: {{name: runtime, namespace: shop}}\nstringData: {{url: 'ENC[AES256_GCM,data:ciphertext]'}}\nsops: {{mac: 'ENC[AES256_GCM,data:ciphertext]'}}\n"
    ))?;
    let (code, output) = policy_check(product.path(), &baukit_root())?;
    assert_eq!(code, Some(0), "{output}");
    assert!(output.contains("Secret/runtime encrypted"), "{output}");
    assert!(!output.contains("ciphertext"), "{output}");
    Ok(())
}

#[test]
fn policy_check_non_tenant_namespaces_skip_tenant_policies_and_say_so() -> Result<()> {
    let unlabelled = PLAIN_WORKLOAD
        .replace("    baukit.dev/process: broker\n", "")
        .replace("namespace: shop", "namespace: devices");
    let product = plain_product(&format!("{PLAIN_WORKLOAD}{unlabelled}"))?;
    let (code, output) = policy_check(product.path(), &baukit_root())?;
    assert_eq!(code, Some(1), "{output}");
    assert!(
        output.contains("FAIL testing-devices: require-baukit-labels: Deployment/devices/broker"),
        "{output}"
    );
    assert!(!output.contains("FAIL testing-shop"), "{output}");

    fs::write(
        product.path().join("baukit-check.toml"),
        "[policy]\nnon-tenant-namespaces = [\"devices\"]\n",
    )?;
    let (code, output) = policy_check(product.path(), &baukit_root())?;
    assert_eq!(code, Some(0), "{output}");
    assert!(
        output.contains("devices is no tenant by [policy] non-tenant-namespaces"),
        "{output}"
    );

    let floating = format!(
        "{PLAIN_WORKLOAD}{}",
        unlabelled.replace(PINNED_IMAGE, "registry.test/broker:latest")
    );
    fs::write(
        product.path().join("deploy/gitops/testing/objects.yaml"),
        floating,
    )?;
    let (code, output) = policy_check(product.path(), &baukit_root())?;
    assert_eq!(code, Some(0), "{output}");
    assert!(
        output.contains("AUDIT testing-devices: disallow-latest-image-tag"),
        "policies without a tenant selector still run: {output}"
    );
    Ok(())
}

const PLACEHOLDER_TAG: &str = ":0.0.0-unset\"";

/// The chart render of the generated product, pinned as a release pins it, in namespace `shop`.
fn live_objects(product: &Path) -> Result<Vec<serde_json::Value>> {
    let output = Command::new("helm")
        .args(["template", "policy-app"])
        .arg(baukit_root().join("deploy/chart/baukit-app"))
        .args(["--namespace", "shop", "--values"])
        .arg(product.join("deploy/values.yaml"))
        .env("PATH", tools_path()?)
        .output()
        .context("running helm template")?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let pinned = String::from_utf8(output.stdout)?.replace(
        PLACEHOLDER_TAG,
        &format!(":0.0.0-unset@sha256:{}\"", "0".repeat(64)),
    );
    let mut objects = Vec::new();
    for document in serde_yaml_ng::Deserializer::from_str(&pinned) {
        let mut object = <serde_json::Value as serde::Deserialize>::deserialize(document)?;
        if let Some(metadata) = object.get_mut("metadata").and_then(|m| m.as_object_mut()) {
            metadata.insert("namespace".to_owned(), "shop".into());
            objects.push(object);
        }
    }
    ensure!(!objects.is_empty(), "helm rendered nothing");
    Ok(objects)
}

fn check_dump(dump: &Path) -> Result<(Option<i32>, String)> {
    let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(["policy", "check", "--resources"])
        .arg(dump)
        .env("PATH", tools_path()?)
        .env_remove("BAUKIT_ROOT")
        .output()
        .context("running baukit policy check --resources")?;
    Ok((
        output.status.code(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
    ))
}

#[test]
fn policy_check_resources_list_dump_passes() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let product = platform_product(parent.path())?;
    let objects = live_objects(&product)?;
    let dump = parent.path().join("live.yaml");
    let list = serde_json::json!({"apiVersion": "v1", "kind": "List", "items": objects});
    fs::write(&dump, serde_yaml_ng::to_string(&list)?)?;
    let (code, output) = check_dump(&dump)?;
    assert_eq!(code, Some(0), "{output}");
    assert!(output.contains("policy check: shop passed "), "{output}");
    assert!(
        output.contains("policy check: 1 namespaces pass"),
        "{output}"
    );
    Ok(())
}

fn http_route(backend: &serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "apiVersion": "gateway.networking.k8s.io/v1",
        "kind": "HTTPRoute",
        "metadata": {"name": "web", "namespace": "shop"},
        "spec": {
            "parentRefs": [{"name": "shop", "namespace": "traefik", "sectionName": "web"}],
            "hostnames": ["shop.example.test"],
            "rules": [{"backendRefs": [backend]}],
        },
    })
}

#[test]
fn policy_check_evaluates_an_http_route() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let product = platform_product(parent.path())?;
    let dump = parent.path().join("live.yaml");
    let check = |backend: &serde_json::Value| -> Result<(Option<i32>, String)> {
        let mut objects = live_objects(&product)?;
        objects.push(http_route(backend));
        let list = serde_json::json!({"apiVersion": "v1", "kind": "List", "items": objects});
        fs::write(&dump, serde_yaml_ng::to_string(&list)?)?;
        check_dump(&dump)
    };
    let (code, output) = check(&serde_json::json!({"name": "web", "port": 80}))?;
    assert_eq!(code, Some(0), "{output}");
    let (code, output) = check(
        &serde_json::json!({"group": "traefik.io", "kind": "TraefikService", "name": "api@internal"}),
    )?;
    assert_eq!(code, Some(1), "{output}");
    assert!(
        output.contains("FAIL shop: restrict-tenant-http-routes: HTTPRoute/shop/web"),
        "{output}"
    );
    Ok(())
}

#[test]
fn policy_check_resources_dump_without_network_policies_fails() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let product = platform_product(parent.path())?;
    let stream: String = live_objects(&product)?
        .iter()
        .filter(|object| object.get("kind").and_then(|kind| kind.as_str()) != Some("NetworkPolicy"))
        .map(|object| serde_json::to_string(object).map(|text| format!("---\n{text}\n")))
        .collect::<Result<_, _>>()?;
    let dump = parent.path().join("live.yaml");
    fs::write(&dump, stream)?;
    let (code, output) = check_dump(&dump)?;
    assert_eq!(code, Some(1), "{output}");
    assert!(
        output.contains(
            "FAIL shop: bundle-workload-netpol: Deployment/shop/policy-app-baukit-app-api"
        ),
        "{output}"
    );
    Ok(())
}

/// Moves the testing overlay of the generated product to its own CNPG Cluster, as its README says.
fn dedicated_postgres_product(parent: &Path) -> Result<(PathBuf, PathBuf)> {
    let product = platform_product(parent)?;
    let overlay = product.join("deploy/gitops/testing");
    let kustomization = overlay.join("kustomization.yaml");
    let text = fs::read_to_string(&kustomization)?;
    fs::write(
        &kustomization,
        text.replacen(
            "components:\n",
            "components:\n  - backing/postgres-dedicated\n",
            1,
        ),
    )?;
    let component = overlay.join("backing/postgres-dedicated");
    fs::write(
        component.join("backup-credentials.enc.yaml"),
        "apiVersion: v1\nkind: Secret\nmetadata: {name: policy-app-postgres-backup}\nstringData: {ACCESS_KEY_ID: 'ENC[AES256_GCM,data:ciphertext]'}\nsops: {mac: 'ENC[AES256_GCM,data:ciphertext]'}\n",
    )?;
    fs::write(
        component.join("app-login.enc.yaml"),
        "apiVersion: v1\nkind: Secret\nmetadata: {name: policy-app-postgres-login}\ntype: kubernetes.io/basic-auth\nstringData: {username: policy_app_app, password: 'ENC[AES256_GCM,data:ciphertext]', uri: 'ENC[AES256_GCM,data:ciphertext]'}\nsops: {mac: 'ENC[AES256_GCM,data:ciphertext]'}\n",
    )?;
    Ok((product, component.join("postgres.yaml")))
}

#[test]
fn policy_check_dedicated_postgres_passes_until_its_scheduled_backup_is_gone() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let (product, postgres) = dedicated_postgres_product(parent.path())?;
    let (code, output) = policy_check(&product, &baukit_root())?;
    assert_eq!(code, Some(0), "{output}");

    let text = fs::read_to_string(&postgres)?;
    let without: Vec<&str> = text
        .split("\n---\n")
        .filter(|document| !document.contains("kind: ScheduledBackup"))
        .collect();
    fs::write(&postgres, without.join("\n---\n"))?;
    let (code, output) = policy_check(&product, &baukit_root())?;
    assert_eq!(code, Some(1), "{output}");
    let failure = output
        .lines()
        .find(|line| line.starts_with("FAIL "))
        .context("a FAIL line")?;
    assert!(
        failure.starts_with(
            "FAIL testing: bundle-backup: Cluster/policy-app-testing/policy-app-postgres: "
        ),
        "{output}"
    );
    for way_out in ["Add a ScheduledBackup", "baukit.dev/backup: none"] {
        assert!(failure.contains(way_out), "{output}");
    }
    Ok(())
}

const STORAGE_WITHOUT_BACKUP: &str = "apiVersion: v1\nkind: PersistentVolumeClaim\nmetadata: {name: artifacts, namespace: shop}\nspec:\n  accessModes: [ReadWriteOnce]\n  resources: {requests: {storage: 1Gi}}\n---\napiVersion: postgresql.cnpg.io/v1\nkind: Cluster\nmetadata: {name: shop-postgres, namespace: shop}\nspec: {instances: 1, smartShutdownTimeout: 0, storage: {size: 1Gi}}\n";

#[test]
fn policy_check_common_annotations_opt_a_whole_overlay_out_of_backups() -> Result<()> {
    let product = plain_product(STORAGE_WITHOUT_BACKUP)?;
    let opt_out = |annotations: &str| {
        fs::write(
            product
                .path()
                .join("deploy/gitops/testing/kustomization.yaml"),
            format!("{KUSTOMIZATION}{annotations}"),
        )
    };
    let failures = |output: &str| -> Vec<String> {
        output
            .lines()
            .filter_map(|line| line.strip_prefix("FAIL testing: bundle-backup: "))
            .filter_map(|line| line.split(':').next().map(str::to_owned))
            .collect()
    };
    let both = [
        "Cluster/shop/shop-postgres",
        "PersistentVolumeClaim/shop/artifacts",
    ];
    let (code, output) = policy_check(product.path(), &baukit_root())?;
    assert_eq!(code, Some(1), "{output}");
    let mut found = failures(&output);
    found.sort_unstable();
    assert_eq!(found, both, "{output}");

    opt_out("commonAnnotations:\n  baukit.dev/backup: none\n")?;
    let (code, output) = policy_check(product.path(), &baukit_root())?;
    assert_eq!(code, Some(1), "{output}");
    assert!(
        output.contains("sets baukit.dev/backup: none without baukit.dev/backup-reason"),
        "{output}"
    );

    opt_out(
        "commonAnnotations:\n  baukit.dev/backup: none\n  baukit.dev/backup-reason: test data, the seed Job writes it again\n",
    )?;
    let (code, output) = policy_check(product.path(), &baukit_root())?;
    assert_eq!(code, Some(0), "{output}");
    Ok(())
}

#[test]
fn policy_check_backups_matter_outside_tenants_but_not_in_a_dump() -> Result<()> {
    let product = plain_product(STORAGE_WITHOUT_BACKUP)?;
    fs::write(
        product.path().join("baukit-check.toml"),
        "[policy]\nnon-tenant-namespaces = [\"shop\"]\n",
    )?;
    let (code, output) = policy_check(product.path(), &baukit_root())?;
    assert_eq!(code, Some(1), "{output}");
    assert!(output.contains("FAIL testing: bundle-backup: "), "{output}");

    let dump = product.path().join("live.yaml");
    fs::write(&dump, STORAGE_WITHOUT_BACKUP)?;
    let (_, output) = check_dump(&dump)?;
    assert!(output.contains("policy check: shop passed "), "{output}");
    assert!(!output.contains("bundle-backup"), "{output}");
    Ok(())
}
