//! Renders every object that Flux would apply to a cluster, from Git checkouts and cached charts.
//! Nothing asks a cluster, and only [`ChartAccess::Fetch`] reaches the network.
//!
//! Secret values never leave this module. It drops them from every object, and it doesn't repeat
//! what a tool printed, because that text can quote the file the tool stumbled over.

mod app;
mod charts;
mod files;
mod release;
mod sources;
mod step;

use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use super::{
    lock::Lock,
    object::{group_of, text},
};
use crate::policy::{
    Tools, documents, in_namespace, kind_of, name_of, namespace_of, redact, unwrap_list,
};
pub use app::AppFiles;
pub use charts::ChartAccess;
use files::Files;
use sources::{SourceFolder, Sources, repository_of};
use step::{Step, Stop, below, gap};

/// The namespace and the name that `flux bootstrap` gives the source and the first Kustomization.
const BOOTSTRAP: &str = "flux-system";
const KUSTOMIZATIONS: &str = "kustomize.toolkit.fluxcd.io";
const RELEASES: &str = "helm.toolkit.fluxcd.io";
const SOURCES: &str = "source.toolkit.fluxcd.io";

/// Which revision of an app the render reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Revisions {
    /// Only what the lock names. Another repository is a gap.
    Locked,
    /// What the lock names, and the newest revision of a repository that it lacks.
    AddMissing,
    /// The newest revision that the local checkout has fetched.
    Newest,
}

#[derive(Debug, Clone)]
pub struct RenderRequest {
    /// The checkout of the GitOps repository. The render reads its files as they are, committed or
    /// not, and leaves out what Git ignores.
    pub root: PathBuf,
    /// The folder of the cluster in it, such as `clusters/example`.
    pub cluster: String,
    /// The folder that holds a checkout of every other repository, each under its own name.
    pub checkouts: PathBuf,
    pub chart_cache: PathBuf,
    pub charts: ChartAccess,
    pub lock: Lock,
    pub revisions: Revisions,
}

/// The file or folder that an object comes from.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Origin {
    /// `host/owner/name`, or `None` for the GitOps repository.
    pub repository: Option<String>,
    /// The folder of the Flux Kustomization, relative to the root of the repository.
    pub path: String,
    /// The file that holds the object, or the `HelmRelease` that wrote it. `None` when no file or
    /// several hold one of that kind and name.
    pub file: Option<String>,
    /// `<namespace>/<name>` of the `HelmRelease` whose chart wrote the object.
    pub release: Option<String>,
}

impl Origin {
    /// The file for a person who looks for it, and the release whose chart wrote the object.
    #[must_use]
    pub fn place(&self) -> String {
        let path = self.file.as_deref().unwrap_or(&self.path);
        let path = match &self.repository {
            Some(repository) => format!("{path} of {repository}"),
            None => path.to_owned(),
        };
        match &self.release {
            Some(release) => format!("the chart of HelmRelease {release} in {path}"),
            None => path,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RenderedObject {
    pub object: Value,
    pub origin: Origin,
}

#[derive(Debug)]
pub struct Rendered {
    /// Sorted by API group, kind, namespace and name.
    pub objects: Vec<RenderedObject>,
    /// The files of every other repository at the revision in use, by `host/owner/name`.
    pub apps: BTreeMap<String, AppFiles>,
    /// What the render could not read and the file that asks for it, sorted.
    pub gaps: BTreeSet<String>,
    /// The revisions in use. It lacks a repository that no source names any more.
    pub lock: Lock,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ObjectKey {
    group: String,
    kind: String,
    namespace: String,
    name: String,
}

impl ObjectKey {
    fn new(group: &str, kind: &str, namespace: &str, name: &str) -> Self {
        Self {
            group: group.to_owned(),
            kind: kind.to_owned(),
            namespace: namespace.to_owned(),
            name: name.to_owned(),
        }
    }

    fn of(object: &Value) -> Self {
        Self::new(
            group_of(object),
            kind_of(object),
            namespace_of(object).unwrap_or_default(),
            name_of(object),
        )
    }
}

/// Renders the cluster. A part that cannot be rendered becomes a gap.
///
/// # Errors
///
/// Fails when a tool is not installed, a work file cannot be written, or the folder of the cluster
/// itself does not build.
pub fn render(request: &RenderRequest, tools: &impl Tools) -> Result<Rendered> {
    let work = tempfile::tempdir().context("creating the work folder of the render")?;
    let mut walk = Walk {
        request,
        tools,
        work: work.path(),
        sources: Sources::new(request, tools, work.path())?,
        objects: BTreeMap::new(),
        apps: BTreeMap::new(),
        gaps: BTreeSet::new(),
        done: BTreeSet::new(),
        files: BTreeMap::new(),
    };
    walk.bootstrap()?;
    while let Some(key) = walk.next() {
        walk.done.insert(key.clone());
        match walk.expand(&key) {
            Ok(()) => {}
            Err(Stop::Gap(text)) => walk.add_gap(&key, &text),
            Err(Stop::Failed(error)) => return Err(error),
        }
    }
    Ok(Rendered {
        objects: walk.objects.into_values().collect(),
        apps: walk.apps,
        gaps: walk.gaps,
        lock: walk.sources.lock,
    })
}

struct Walk<'a, T> {
    request: &'a RenderRequest,
    tools: &'a T,
    work: &'a Path,
    sources: Sources<'a, T>,
    objects: BTreeMap<ObjectKey, RenderedObject>,
    apps: BTreeMap<String, AppFiles>,
    gaps: BTreeSet<String>,
    done: BTreeSet<ObjectKey>,
    /// By the folder of the source.
    files: BTreeMap<PathBuf, Files>,
}

impl<T: Tools> Walk<'_, T> {
    /// Builds the folder of the cluster as `flux bootstrap` points Flux at it.
    fn bootstrap(&mut self) -> Result<()> {
        let cluster = &self.request.cluster;
        let kustomization = json!({
            "apiVersion": "kustomize.toolkit.fluxcd.io/v1",
            "kind": "Kustomization",
            "metadata": {"name": BOOTSTRAP, "namespace": BOOTSTRAP},
            "spec": {
                "interval": "10m",
                "path": cluster,
                "prune": true,
                "sourceRef": {"kind": "GitRepository", "name": BOOTSTRAP},
            },
        });
        let root = self.sources.root();
        match self.build(&kustomization, &root) {
            Ok(()) => {}
            Err(Stop::Gap(text)) => {
                bail!("{text}; run `kustomize build {cluster}` to see the reason")
            }
            Err(Stop::Failed(error)) => return Err(error),
        }
        self.sources.root_repository = self
            .object(SOURCES, "GitRepository", BOOTSTRAP, BOOTSTRAP)
            .and_then(|source| text(source, "/spec/url"))
            .map(repository_of);
        Ok(())
    }

    /// The next Flux object to expand. The bootstrap Kustomization goes first, because it may
    /// substitute variables in all others, and releases go last, because they read `ConfigMaps`.
    fn next(&self) -> Option<ObjectKey> {
        let open = |group: &'static str, kind: &'static str| {
            self.objects
                .keys()
                .filter(move |key| key.group == group && key.kind == kind)
                .filter(|key| !self.done.contains(*key))
        };
        let bootstrap = ObjectKey::new(KUSTOMIZATIONS, "Kustomization", BOOTSTRAP, BOOTSTRAP);
        open(KUSTOMIZATIONS, "Kustomization")
            .find(|key| **key == bootstrap)
            .or_else(|| open(KUSTOMIZATIONS, "Kustomization").next())
            .or_else(|| open(RELEASES, "HelmRelease").next())
            .cloned()
    }

    fn expand(&mut self, key: &ObjectKey) -> Step<()> {
        let Some(RenderedObject { object, origin }) = self.objects.get(key).cloned() else {
            return Ok(());
        };
        if key.group == RELEASES {
            let objects = release::render(self, &object)?;
            let origin = Origin {
                release: Some(format!("{}/{}", key.namespace, key.name)),
                ..origin
            };
            self.add(objects.into_iter().map(|object| RenderedObject {
                object,
                origin: origin.clone(),
            }));
            return Ok(());
        }
        let kind = text(&object, "/spec/sourceRef/kind").unwrap_or_default();
        let name = text(&object, "/spec/sourceRef/name").unwrap_or_default();
        let namespace = text(&object, "/spec/sourceRef/namespace").unwrap_or(&key.namespace);
        let label = format!("Kustomization {}/{}", key.namespace, key.name);
        if kind != "GitRepository" {
            return gap(format!("{label} reads a {kind}, which the map cannot read"));
        }
        let folder = match self.object(SOURCES, kind, namespace, name).cloned() {
            Some(source) => self
                .source_folder(&source)
                .map_err(|stop| stop.in_part(&label))?,
            None if (namespace, name) == (BOOTSTRAP, BOOTSTRAP) => self.sources.root(),
            None => {
                return gap(format!(
                    "{label} needs GitRepository {namespace}/{name}, which is not rendered"
                ));
            }
        };
        self.build(&object, &folder)
    }

    /// Names the file of the Flux object that a gap belongs to.
    fn add_gap(&mut self, key: &ObjectKey, text: &str) {
        let place = self.objects.get(key).map(|found| found.origin.place());
        self.gaps.insert(match place {
            Some(place) => format!("{text} (in {place})"),
            None => text.to_owned(),
        });
    }

    fn build(&mut self, kustomization: &Value, folder: &SourceFolder) -> Step<()> {
        let namespace = namespace_of(kustomization).unwrap_or_default();
        let name = name_of(kustomization);
        let label = format!("Kustomization {namespace}/{name}");
        let relative = text(kustomization, "/spec/path").unwrap_or(".");
        let Some(path) = below(&folder.path, relative).filter(|path| path.is_dir()) else {
            return gap(format!("{label} names no folder of its source: {relative}"));
        };
        let prepared = self.prepared(kustomization, &label);
        let file = tempfile::tempdir_in(self.work).context("creating a folder for a build")?;
        let file_path = release::write(file.path(), "kustomization.json", &prepared.to_string())?;
        let arguments = [
            "build",
            "kustomization",
            name,
            "--namespace",
            namespace,
            "--path",
            &path.display().to_string(),
            "--kustomization-file",
            &file_path.display().to_string(),
            "--dry-run",
        ]
        .map(str::to_owned);
        let output = self.tools.run("flux", &arguments)?;
        let objects = match objects_in(&output.stdout) {
            Ok(objects) if output.success => objects,
            _ => return gap(format!("flux build failed for {label}")),
        };
        let target = text(kustomization, "/spec/targetNamespace");
        let origin = Origin {
            repository: folder.repository.clone(),
            path: relative.trim_start_matches("./").to_owned(),
            file: None,
            release: None,
        };
        let files = match self.files.entry(folder.path.clone()) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(open) => open.insert(Files::read(&folder.path)?),
        };
        let found: Vec<RenderedObject> = objects
            .into_iter()
            .map(|object| {
                let object = match target {
                    Some(target) => in_namespace(object, target),
                    None => object,
                };
                let file = files.of(kind_of(&object), name_of(&object), &origin.path);
                let origin = Origin {
                    file,
                    ..origin.clone()
                };
                RenderedObject { object, origin }
            })
            .collect();
        self.add(found);
        self.read_app_files(folder);
        Ok(())
    }

    fn read_app_files(&mut self, folder: &SourceFolder) {
        let Some(repository) = &folder.repository else {
            return;
        };
        if !self.apps.contains_key(repository) {
            let (files, gaps) = AppFiles::read(repository, &folder.path);
            self.gaps.extend(gaps);
            self.apps.insert(repository.clone(), files);
        }
    }

    /// The Kustomization without decryption, which needs a key, and with the variables of its
    /// `ConfigMaps` written into it, which `flux build --dry-run` doesn't look up.
    fn prepared(&mut self, kustomization: &Value, label: &str) -> Value {
        let mut prepared = kustomization.clone();
        if let Some(spec) = prepared.get_mut("spec").and_then(Value::as_object_mut) {
            spec.remove("decryption");
        }
        let Some(build) = prepared
            .pointer_mut("/spec/postBuild")
            .and_then(Value::as_object_mut)
        else {
            return prepared;
        };
        let references = build.remove("substituteFrom");
        let mut variables = serde_json::Map::new();
        for reference in references.iter().filter_map(Value::as_array).flatten() {
            let kind = text(reference, "/kind").unwrap_or_default();
            let name = text(reference, "/name").unwrap_or_default();
            let namespace = namespace_of(kustomization).unwrap_or_default();
            let found = self
                .object("", kind, namespace, name)
                .filter(|_| kind == "ConfigMap")
                .and_then(|object| object.get("data")?.as_object());
            if let Some(found) = found {
                variables.extend(found.clone());
            } else if reference.get("optional").and_then(Value::as_bool) != Some(true) {
                let gap = format!(
                    "{label} takes variables from {kind} {namespace}/{name}, which the map cannot \
                     read"
                );
                self.add_gap(&ObjectKey::of(kustomization), &gap);
            }
        }
        if let Some(Value::Object(own)) = build.remove("substitute") {
            variables.extend(own);
        }
        build.insert("substitute".to_owned(), Value::Object(variables));
        prepared
    }

    fn source_folder(&mut self, source: &Value) -> Step<SourceFolder> {
        let objects = &self.objects;
        self.sources.folder(source, &|namespace, name| {
            let key = ObjectKey::new(SOURCES, "GitRepository", namespace, name);
            objects.get(&key).map(|found| found.object.clone())
        })
    }

    fn object(&self, group: &str, kind: &str, namespace: &str, name: &str) -> Option<&Value> {
        self.objects
            .get(&ObjectKey::new(group, kind, namespace, name))
            .map(|found| &found.object)
    }

    fn add(&mut self, objects: impl IntoIterator<Item = RenderedObject>) {
        for found in objects {
            self.objects.insert(ObjectKey::of(&found.object), found);
        }
    }
}

/// The objects of a multi-document YAML text, without secret values.
fn objects_in(text: &str) -> Result<Vec<Value>> {
    Ok(documents(text)?
        .into_iter()
        .flat_map(unwrap_list)
        .map(without_secrets)
        .collect())
}

fn without_secrets(object: Value) -> Value {
    let (mut object, _) = redact(object);
    if kind_of(&object) == "Secret"
        && let Some(metadata) = object.get_mut("metadata").and_then(Value::as_object_mut)
    {
        metadata.remove("annotations");
    }
    object
}

#[cfg(test)]
mod tests {
    use super::*;

    const MARKER: &str = "marker-value";

    #[test]
    fn no_place_in_a_secret_keeps_its_value() -> Result<()> {
        let secret = |name: &str| {
            json!({
                "apiVersion": "v1",
                "kind": "Secret",
                "metadata": {
                    "name": name,
                    "annotations": {"kubectl.kubernetes.io/last-applied-configuration": MARKER},
                },
                "stringData": {"token": MARKER},
            })
        };
        let list = json!({"apiVersion": "v1", "kind": "List", "items": [secret("b"), secret("c")]});
        let objects = objects_in(&format!("{}\n---\n{list}\n", secret("a")))?;
        let names: Vec<&str> = objects.iter().map(name_of).collect();
        assert_eq!(names, ["a", "b", "c"]);
        for object in &objects {
            assert!(!object.to_string().contains(MARKER), "{object}");
            assert!(object.pointer("/stringData/token").is_some(), "{object}");
        }
        Ok(())
    }
}
