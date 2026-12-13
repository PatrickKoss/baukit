use anyhow::bail;

use super::*;
use crate::policy::ToolOutput;

const DEPLOYMENT: &str = "apiVersion: apps/v1\nkind: Deployment\nmetadata: {name: api}\nspec: {template: {spec: {containers: [{name: api, image: 'shop/api:1'}]}}}\n";
const APP_RELEASE: &str = "kind: HelmRelease\nmetadata: {name: shop, namespace: shop}\nspec: {chart: {spec: {chart: ./deploy/chart/baukit-app}}}\n";
const DIGEST: &str = "@sha256:";

/// `kustomize build` prints `built`, and `helm template` prints one Deployment.
struct FakeTools {
    built: String,
}

impl Tools for FakeTools {
    fn run(&self, program: &str, _: &[String]) -> Result<ToolOutput> {
        let stdout = match program {
            "kustomize" => self.built.clone(),
            "helm" => DEPLOYMENT.to_owned(),
            other => bail!("unexpected {other}"),
        };
        Ok(ToolOutput {
            success: true,
            stdout,
            stderr: String::new(),
        })
    }
}

fn check(built: &[&str], non_tenants: &[&str]) -> Result<Profiles> {
    let product = product(&["testing"])?;
    let work = tempfile::tempdir()?;
    let non_tenants: Vec<String> = non_tenants.iter().map(|name| (*name).to_owned()).collect();
    let context = OverlayContext {
        tools: &FakeTools {
            built: built.join("---\n"),
        },
        root: product.path(),
        chart: Path::new("chart"),
        work: work.path(),
        siblings: &["suite".to_owned()],
        non_tenants: &non_tenants,
    };
    let mut found = Profiles::default();
    add_profiles(&context, &mut found)?;
    Ok(found)
}

fn product(overlays: &[&str]) -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir()?;
    for overlay in overlays {
        let directory = root.path().join(OVERLAYS).join(overlay);
        fs::create_dir_all(&directory)?;
        fs::write(
            directory.join("kustomization.yaml"),
            "kind: Kustomization\n",
        )?;
    }
    Ok(root)
}

fn object(kind: &str, name: &str, namespace: &str) -> String {
    format!("apiVersion: v1\nkind: {kind}\nmetadata: {{name: {name}, namespace: {namespace}}}\n")
}

/// `(name, namespace, tenant, kinds)` of each profile.
fn shape(found: &Profiles) -> Vec<(&str, &str, bool, Vec<&str>)> {
    found
        .profiles
        .iter()
        .map(|profile| {
            (
                profile.name.as_str(),
                profile.namespace.as_str(),
                profile.tenant,
                profile.objects.iter().map(kind_of).collect(),
            )
        })
        .collect()
}

#[test]
fn plain_objects_join_the_release_of_their_namespace() -> Result<()> {
    let policy = object("NetworkPolicy", "api", "shop");
    let found = check(&[APP_RELEASE, &policy], &[])?;
    assert_eq!(
        shape(&found),
        [(
            "testing",
            "shop",
            true,
            vec!["Deployment", "HelmRelease", "NetworkPolicy"]
        )]
    );
    assert!(found.notes.is_empty(), "{:?}", found.notes);
    Ok(())
}

#[test]
fn only_chart_renders_get_a_release_digest() -> Result<()> {
    let plain = DEPLOYMENT.replace("{name: api}\nspec", "{name: plain, namespace: shop}\nspec");
    let found = check(&[APP_RELEASE, &plain], &[])?;
    let images: Vec<bool> = found.profiles[0]
        .objects
        .iter()
        .filter_map(|object| object.pointer("/spec/template/spec/containers/0/image"))
        .map(|image| image.as_str().unwrap_or_default().contains(DIGEST))
        .collect();
    assert_eq!(images, [true, false]);
    Ok(())
}

#[test]
fn each_namespace_is_a_profile_and_undecided_ones_are_tenants_with_a_note() -> Result<()> {
    let devices = object("Service", "broker", "devices");
    let shop = object("Service", "api", "shop");
    let found = check(&[&devices, &shop], &["devices"])?;
    assert_eq!(
        shape(&found),
        [
            ("testing-devices", "devices", false, vec!["Service"]),
            ("testing-shop", "shop", true, vec!["Service"]),
        ]
    );
    assert_eq!(
        found.notes,
        [
            "deploy/gitops/testing: devices is no tenant by [policy] non-tenant-namespaces, so the tenant policies and the bundle checks other than bundle-backup skip it",
            "deploy/gitops/testing: no Namespace object says whether shop is a tenant, so it is checked as one; list it under [policy] non-tenant-namespaces if it is not",
        ]
    );
    Ok(())
}

#[test]
fn the_label_of_a_rendered_namespace_decides() -> Result<()> {
    let tenant =
        "kind: Namespace\nmetadata: {name: shop, labels: {baukit.dev/tenant: 'true'}}\n".to_owned();
    let found = check(&[&tenant], &[])?;
    assert_eq!(
        shape(&found),
        [("testing", "shop", true, vec!["Namespace"])]
    );
    assert!(found.notes.is_empty(), "{:?}", found.notes);

    for other in [
        tenant.replace("'true'", "'false'"),
        tenant.replace("tenant:", "environment:"),
    ] {
        let found = check(&[&other], &[])?;
        assert_eq!(
            shape(&found),
            [("testing", "shop", false, vec!["Namespace"])]
        );
        assert!(
            found.notes[0].contains("has no label baukit.dev/tenant"),
            "{:?}",
            found.notes
        );
    }
    Ok(())
}

#[test]
fn objects_without_a_namespace_are_placed_and_named() -> Result<()> {
    let bare = "kind: ConfigMap\nmetadata: {name: bare}\n";
    let shop = object("Service", "api", "shop");
    let found = check(&[&shop, bare], &[])?;
    assert_eq!(
        shape(&found),
        [("testing", "shop", true, vec!["Service", "ConfigMap"])]
    );
    assert!(
        found.notes[0].ends_with("no namespace set on ConfigMap/bare, checked in shop"),
        "{:?}",
        found.notes
    );

    let blog = object("Service", "api", "blog");
    let found = check(&[&shop, &blog, bare], &[])?;
    assert!(
        found.notes[0].ends_with("checked in product"),
        "{:?}",
        found.notes
    );
    Ok(())
}

#[test]
fn cluster_scoped_objects_are_checked_with_or_without_a_namespace() -> Result<()> {
    let role = "kind: ClusterRole\nmetadata: {name: reader}\n";
    let found = check(&[role], &[])?;
    assert_eq!(shape(&found), [("testing", "", false, vec!["ClusterRole"])]);
    let shop = object("Service", "api", "shop");
    let found = check(&[role, &shop], &[])?;
    assert_eq!(
        shape(&found),
        [("testing", "shop", true, vec!["Service", "ClusterRole"])]
    );
    Ok(())
}

#[test]
fn other_charts_and_flux_kustomizations_get_a_note() -> Result<()> {
    let found = check(
        &[
            "kind: HelmRelease\nmetadata: {name: redis, namespace: shop}\nspec: {chart: {spec: {chart: redis}}}\n",
            "kind: HelmRelease\nmetadata: {name: umbrella, namespace: shop}\nspec: {chartRef: {kind: OCIRepository, name: source}}\n",
            "kind: OCIRepository\nmetadata: {name: source, namespace: shop}\nspec: {url: 'oci://registry.test/umbrella'}\n",
            "kind: HelmRelease\nmetadata: {name: lost, namespace: shop}\nspec: {}\n",
            "apiVersion: kustomize.toolkit.fluxcd.io/v1\nkind: Kustomization\nmetadata: {name: more, namespace: shop}\n",
        ],
        &[],
    )?;
    let notes = found.notes.join("\n");
    for part in [
        "HelmRelease redis installs redis, not baukit-app",
        "HelmRelease umbrella installs oci://registry.test/umbrella, not baukit-app",
        "HelmRelease lost installs a chart this overlay does not name, not baukit-app",
        "Flux Kustomization more applies another path",
    ] {
        assert!(notes.contains(part), "{part} is missing in {notes}");
    }
    Ok(())
}

#[test]
fn a_chart_reference_to_baukit_app_renders() -> Result<()> {
    let found = check(
        &[
            "kind: HelmRelease\nmetadata: {name: shop, namespace: flux}\nspec: {targetNamespace: shop, valuesFrom: [{name: more}], values: {suite: {}}, chartRef: {kind: OCIRepository, name: source}}\n",
            "kind: OCIRepository\nmetadata: {name: source, namespace: flux}\nspec: {url: 'oci://registry.test/charts/baukit-app'}\n",
        ],
        &["flux"],
    )?;
    assert_eq!(
        shape(&found),
        [
            (
                "testing-flux",
                "flux",
                false,
                vec!["HelmRelease", "OCIRepository"]
            ),
            ("testing-shop", "shop", true, vec!["Deployment"]),
        ]
    );
    assert!(
        found.notes[0].contains("HelmRelease shop sets valuesFrom"),
        "{:?}",
        found.notes
    );
    assert!(
        found.notes[1].contains("HelmRelease shop holds values for sibling charts under suite"),
        "{:?}",
        found.notes
    );
    Ok(())
}

#[test]
fn encrypted_secrets_are_named_without_their_content() -> Result<()> {
    let found = check(
        &[
            "kind: Secret\nmetadata: {name: runtime, namespace: shop}\nstringData: {url: 'ENC[AES256_GCM,data:abc]'}\nsops: {mac: 'ENC[AES256_GCM,data:def]'}\n",
        ],
        &["shop"],
    )?;
    assert!(
        found.notes[0].contains("Secret/runtime encrypted"),
        "{:?}",
        found.notes
    );
    assert!(!format!("{found:?}").contains("ENC["), "{found:?}");
    Ok(())
}

#[test]
fn overlays_are_direct_children_and_nested_ones_get_a_note() -> Result<()> {
    let root = product(&["base", "testing", "fixtures/canary"])?;
    let component = root.path().join(OVERLAYS).join("redis");
    fs::create_dir_all(&component)?;
    fs::write(component.join("kustomization.yaml"), "kind: Component\n")?;
    let mut notes = Vec::new();
    let names: Vec<String> = overlays(root.path(), &mut notes)?
        .into_iter()
        .map(|overlay| overlay.name)
        .collect();
    assert_eq!(names, ["testing"]);
    assert_eq!(notes.len(), 1);
    assert!(notes[0].starts_with("deploy/gitops/fixtures/canary is not checked"));
    Ok(())
}

#[test]
fn an_overlay_without_objects_gets_a_note() -> Result<()> {
    let found = check(&[""], &[])?;
    assert!(found.profiles.is_empty());
    assert_eq!(
        found.notes,
        ["deploy/gitops/testing renders no object, so no policy runs on it"]
    );
    Ok(())
}
