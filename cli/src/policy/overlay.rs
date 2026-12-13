//! The `deploy/gitops` overlays. Each namespace of an overlay becomes one profile that holds the
//! plain objects of the overlay and the renders of its baukit-app releases, so the cross-resource
//! checks see what runs side by side. Whatever the check cannot see gets a note.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde_json::Value;

use super::{
    render::{AppRelease, Profile, Profiles, documents, render_app},
    scope::{in_namespace, is_cluster_scoped, kind_of, name_of, namespace_of},
    secrets::redact,
    tools::{Tools, stdout_of},
    values::without_siblings,
};

pub const OVERLAYS: &str = "deploy/gitops";
const CHART_NAME: &str = "baukit-app";
const SKIPPED_OVERLAYS: [&str; 1] = ["base"];
const KUSTOMIZATION_FILES: [&str; 3] = ["kustomization.yaml", "kustomization.yml", "Kustomization"];
const DEFAULT_RELEASE: &str = "product";
const DEFAULT_NAMESPACE: &str = "product";
const TENANT_LABEL: &str = "/metadata/labels/baukit.dev~1tenant";
const FLUX_KUSTOMIZE_GROUP: &str = "kustomize.toolkit.fluxcd.io/";

/// What every overlay of one product is rendered with.
pub struct OverlayContext<'a, T> {
    pub tools: &'a T,
    pub root: &'a Path,
    pub chart: &'a Path,
    pub work: &'a Path,
    /// Keys `baukit-check.toml` declares as values of another chart.
    pub siblings: &'a [String],
    /// Namespaces `baukit-check.toml` declares as no tenants.
    pub non_tenants: &'a [String],
}

struct Overlay {
    name: String,
    path: PathBuf,
}

impl Overlay {
    fn label(&self) -> String {
        format!("{OVERLAYS}/{}", self.name)
    }
}

/// The objects of one overlay by namespace. Cluster-scoped objects other than Namespaces sit apart.
#[derive(Default)]
struct Contents {
    namespaces: BTreeMap<String, Vec<Value>>,
    cluster: Vec<Value>,
    app_namespaces: BTreeSet<String>,
    chart_versions: BTreeSet<Option<String>>,
    encrypted: Vec<String>,
}

/// The objects of one overlay as Flux applies them, with every baukit-app release rendered.
#[derive(Debug)]
pub struct RenderedOverlay {
    /// The directory, such as `deploy/gitops/testing`.
    pub label: String,
    pub objects: Vec<Value>,
    /// The chart versions of its baukit-app releases, without the `v` of a Git tag, and `None` for a
    /// release that names no version.
    pub chart_versions: BTreeSet<Option<String>>,
    pub notes: Vec<String>,
}

/// Renders every overlay, or only the one named `only`.
///
/// # Errors
///
/// Fails when an overlay does not render or no overlay has the name `only`.
pub fn rendered<T: Tools>(
    context: &OverlayContext<'_, T>,
    only: Option<&str>,
) -> Result<Vec<RenderedOverlay>> {
    let mut found = overlays(context.root, &mut Vec::new())?;
    if let Some(only) = only {
        found.retain(|overlay| overlay.name == only);
        ensure!(!found.is_empty(), "there is no overlay {OVERLAYS}/{only}");
    }
    found
        .iter()
        .map(|overlay| {
            let mut notes = Vec::new();
            let contents = contents(context, overlay, &mut notes)?;
            Ok(RenderedOverlay {
                label: overlay.label(),
                objects: contents
                    .namespaces
                    .into_values()
                    .flatten()
                    .chain(contents.cluster)
                    .collect(),
                chart_versions: contents.chart_versions,
                notes,
            })
        })
        .collect()
}

/// True when the product has at least one overlay to check.
pub fn any(root: &Path) -> Result<bool> {
    Ok(!overlays(root, &mut Vec::new())?.is_empty())
}

pub fn add_profiles<T: Tools>(context: &OverlayContext<'_, T>, found: &mut Profiles) -> Result<()> {
    for overlay in overlays(context.root, &mut found.notes)? {
        let contents = contents(context, &overlay, &mut found.notes)?;
        found
            .profiles
            .extend(profiles_of(context, &overlay, contents, &mut found.notes));
    }
    Ok(())
}

fn contents<T: Tools>(
    context: &OverlayContext<'_, T>,
    overlay: &Overlay,
    notes: &mut Vec<String>,
) -> Result<Contents> {
    let args = ["build".to_owned(), overlay.path.display().to_string()];
    let built = documents(&stdout_of(context.tools, "kustomize", &args)?)
        .with_context(|| format!("reading the objects of {}", overlay.label()))?;
    let mut contents = Contents::default();
    let mut homeless = Vec::new();
    for (index, object) in built.iter().enumerate() {
        if kind_of(object) == "HelmRelease" {
            let file = format!("values-{}-{index}.json", overlay.name);
            add_release(
                context,
                &overlay.label(),
                (object, chart_of(object, &built)),
                &file,
                &mut contents,
                notes,
            )?;
            if installs_app(chart_of(object, &built)) {
                contents
                    .chart_versions
                    .insert(chart_version(object, &built));
            }
        }
        if is_flux_kustomization(object) {
            notes.push(format!(
                "{}: the Flux Kustomization {} applies another path, whose objects are not checked here",
                overlay.label(),
                name_of(object)
            ));
        }
        let (object, encrypted) = redact(object.clone());
        if encrypted {
            contents
                .encrypted
                .push(format!("{}/{}", kind_of(&object), name_of(&object)));
        }
        if kind_of(&object) == "Namespace" {
            let name = name_of(&object).to_owned();
            contents.namespaces.entry(name).or_default().push(object);
        } else if is_cluster_scoped(&object) {
            contents.cluster.push(object);
        } else if let Some(namespace) = namespace_of(&object).map(str::to_owned) {
            contents
                .namespaces
                .entry(namespace)
                .or_default()
                .push(object);
        } else {
            homeless.push(object);
        }
    }
    place_homeless(&overlay.label(), homeless, &mut contents, notes);
    if !contents.encrypted.is_empty() {
        notes.push(format!(
            "{}: {} encrypted, so only names, types and keys are checked",
            overlay.label(),
            contents.encrypted.join(", ")
        ));
    }
    Ok(contents)
}

/// Adds the render of a baukit-app release. The objects of any other chart stay unseen.
fn add_release<T: Tools>(
    context: &OverlayContext<'_, T>,
    label: &str,
    (release, chart): (&Value, Option<&str>),
    values_file: &str,
    contents: &mut Contents,
    notes: &mut Vec<String>,
) -> Result<()> {
    let name = name_of(release);
    if !installs_app(chart) {
        notes.push(format!(
            "{label}: HelmRelease {name} installs {}, not {CHART_NAME}, so the objects of that chart are not checked",
            chart.unwrap_or("a chart this overlay does not name")
        ));
        return Ok(());
    }
    for field in ["valuesFrom", "postRenderers"] {
        if release.pointer(&format!("/spec/{field}")).is_some() {
            notes.push(format!(
                "{label}: HelmRelease {name} sets {field}, which the render of {CHART_NAME} leaves out"
            ));
        }
    }
    let text = |pointer: &str| release.pointer(pointer).and_then(Value::as_str);
    let namespace = text("/spec/targetNamespace")
        .or_else(|| namespace_of(release))
        .unwrap_or(DEFAULT_NAMESPACE);
    let values = release.pointer("/spec/values").cloned().unwrap_or_default();
    let (values, note) = without_siblings(
        context.root,
        &format!("{label}: HelmRelease {name}"),
        values,
        context.siblings,
    );
    notes.extend(note);
    let rendered = render_app(
        context.tools,
        context.chart,
        &context.work.join(values_file),
        &AppRelease {
            name: text("/spec/releaseName")
                .or_else(|| text("/metadata/name"))
                .unwrap_or(DEFAULT_RELEASE),
            namespace,
            values: &values,
        },
    )
    .with_context(|| format!("rendering {CHART_NAME} for {label}"))?;
    contents.app_namespaces.insert(namespace.to_owned());
    contents
        .namespaces
        .entry(namespace.to_owned())
        .or_default()
        .extend(rendered);
    Ok(())
}

fn installs_app(chart: Option<&str>) -> bool {
    chart.and_then(|chart| chart.rsplit('/').next()) == Some(CHART_NAME)
}

/// The version of the chart a HelmRelease installs: the tag of the source it refers to, else the
/// version it asks a Helm repository for.
fn chart_version(release: &Value, built: &[Value]) -> Option<String> {
    let reference = release
        .pointer("/spec/chartRef")
        .or_else(|| release.pointer("/spec/chart/spec/sourceRef"));
    let source = reference.and_then(|reference| {
        built.iter().find(|object| {
            object.get("kind") == reference.get("kind")
                && object.pointer("/metadata/name") == reference.get("name")
        })
    });
    source
        .and_then(|source| source.pointer("/spec/ref/tag"))
        .or_else(|| release.pointer("/spec/chart/spec/version"))
        .and_then(Value::as_str)
        .map(|version| version.strip_prefix('v').unwrap_or(version).to_owned())
}

/// The chart a HelmRelease installs: its own path or name, or the URL of the source it refers to.
fn chart_of<'a>(release: &'a Value, built: &'a [Value]) -> Option<&'a str> {
    let own = release.pointer("/spec/chart/spec/chart");
    let referenced = || {
        let name = release.pointer("/spec/chartRef/name")?;
        let kind = release.pointer("/spec/chartRef/kind")?;
        let source = built.iter().find(|object| {
            object.get("kind") == Some(kind) && object.pointer("/metadata/name") == Some(name)
        });
        source
            .and_then(|source| {
                source
                    .pointer("/spec/url")
                    .or_else(|| source.pointer("/spec/chart"))
            })
            .or(Some(name))
    };
    own.or_else(referenced).and_then(Value::as_str)
}

fn is_flux_kustomization(object: &Value) -> bool {
    kind_of(object) == "Kustomization"
        && object
            .get("apiVersion")
            .and_then(Value::as_str)
            .is_some_and(|version| version.starts_with(FLUX_KUSTOMIZE_GROUP))
}

/// Puts objects without a namespace into the overlay's only one, as a Flux `targetNamespace` would.
fn place_homeless(
    label: &str,
    homeless: Vec<Value>,
    contents: &mut Contents,
    notes: &mut Vec<String>,
) {
    if homeless.is_empty() {
        return;
    }
    let mut names = contents.namespaces.keys();
    let namespace = match (names.next(), names.next()) {
        (Some(only), None) => only.clone(),
        _ => DEFAULT_NAMESPACE.to_owned(),
    };
    let listed: Vec<String> = homeless
        .iter()
        .map(|object| format!("{}/{}", kind_of(object), name_of(object)))
        .collect();
    notes.push(format!(
        "{label}: no namespace set on {}, checked in {namespace}",
        listed.join(", ")
    ));
    contents
        .namespaces
        .entry(namespace.clone())
        .or_default()
        .extend(
            homeless
                .into_iter()
                .map(|object| in_namespace(object, &namespace)),
        );
}

fn profiles_of<T>(
    context: &OverlayContext<'_, T>,
    overlay: &Overlay,
    contents: Contents,
    notes: &mut Vec<String>,
) -> Vec<Profile> {
    let single = contents.namespaces.len() == 1;
    let mut cluster = contents.cluster;
    let mut profiles = Vec::new();
    for (namespace, mut objects) in contents.namespaces {
        let (tenant, note) = tenancy(
            context.non_tenants,
            &namespace,
            &objects,
            contents.app_namespaces.contains(&namespace),
        );
        notes.extend(note.map(|note| format!("{}: {note}", overlay.label())));
        objects.append(&mut cluster);
        profiles.push(Profile {
            name: if single {
                overlay.name.clone()
            } else {
                format!("{}-{namespace}", overlay.name)
            },
            namespace,
            objects,
            tenant,
            rendered: true,
        });
    }
    if !cluster.is_empty() {
        profiles.push(Profile {
            name: overlay.name.clone(),
            namespace: String::new(),
            objects: cluster,
            tenant: false,
            rendered: true,
        });
    }
    if profiles.is_empty() {
        notes.push(format!(
            "{} renders no object, so no policy runs on it",
            overlay.label()
        ));
    }
    profiles
}

/// Whether the namespace is a tenant, and the note a reader needs to judge that. The label of a
/// rendered Namespace decides. Without one, the namespace counts as a tenant, the stricter reading.
fn tenancy(
    non_tenants: &[String],
    namespace: &str,
    objects: &[Value],
    has_app_release: bool,
) -> (bool, Option<String>) {
    if non_tenants.iter().any(|name| name == namespace) {
        let note = format!(
            "{namespace} is no tenant by [policy] non-tenant-namespaces, so the tenant policies and the bundle checks other than bundle-backup skip it"
        );
        return (false, Some(note));
    }
    let declared = objects
        .iter()
        .find(|object| kind_of(object) == "Namespace")
        .map(|object| object.pointer(TENANT_LABEL).and_then(Value::as_str) == Some("true"));
    match declared {
        Some(true) => (true, None),
        Some(false) => {
            let note = format!(
                "the Namespace {namespace} has no label baukit.dev/tenant: \"true\", so the tenant policies and the bundle checks other than bundle-backup skip it"
            );
            (false, Some(note))
        }
        None if has_app_release => (true, None),
        None => {
            let note = format!(
                "no Namespace object says whether {namespace} is a tenant, so it is checked as one; list it under [policy] non-tenant-namespaces if it is not"
            );
            (true, Some(note))
        }
    }
}

/// The direct children of `deploy/gitops` that kustomize builds on their own.
fn overlays(root: &Path, notes: &mut Vec<String>) -> Result<Vec<Overlay>> {
    let mut found = Vec::new();
    for path in directories(&root.join(OVERLAYS))? {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        if SKIPPED_OVERLAYS.contains(&name.as_str()) {
            continue;
        }
        let Some(kustomization) = kustomization_of(&path) else {
            for nested in directories(&path)? {
                if kustomization_of(&nested).is_some() {
                    notes.push(format!(
                        "{} is not checked, because an overlay is a direct child of {OVERLAYS}",
                        nested.strip_prefix(root).unwrap_or(&nested).display()
                    ));
                }
            }
            continue;
        };
        let parsed: Value = serde_yaml_ng::from_str(&fs::read_to_string(&kustomization)?)
            .with_context(|| format!("parsing {}", kustomization.display()))?;
        if kind_of(&parsed) != "Component" {
            found.push(Overlay { name, path });
        }
    }
    Ok(found)
}

fn directories(parent: &Path) -> Result<Vec<PathBuf>> {
    if !parent.is_dir() {
        return Ok(Vec::new());
    }
    let mut found = Vec::new();
    for entry in fs::read_dir(parent).with_context(|| format!("reading {}", parent.display()))? {
        let path = entry?.path();
        if path.is_dir() {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}

fn kustomization_of(directory: &Path) -> Option<PathBuf> {
    KUSTOMIZATION_FILES
        .iter()
        .map(|file| directory.join(file))
        .find(|path| path.is_file())
}

#[cfg(test)]
mod tests;
