//! Renders one Flux `HelmRelease` with `helm template`.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde_json::{Map, Value, json};

use super::{
    SOURCES, Walk,
    charts::{self, RemoteChart},
    objects_in,
    step::{Step, below, gap},
};
use crate::{
    platform::object::text,
    policy::{Tools, in_namespace, name_of, namespace_of},
};

const DEFAULT_VALUES_KEY: &str = "values.yaml";
/// What a chart may ask the cluster for before it renders an object of an operator.
const API_VERSIONS: [&str; 7] = [
    "monitoring.coreos.com/v1",
    "monitoring.coreos.com/v1/ServiceMonitor",
    "monitoring.coreos.com/v1/PodMonitor",
    "monitoring.coreos.com/v1/PrometheusRule",
    "gateway.networking.k8s.io/v1",
    "cert-manager.io/v1",
    "traefik.io/v1alpha1",
];
/// The parts of a kustomize post-renderer that Flux supports.
const POST_RENDERER_FIELDS: [&str; 2] = ["patches", "images"];

/// The objects of the release, without secret values.
pub fn render<T: Tools>(walk: &mut Walk<'_, T>, release: &Value) -> Step<Vec<Value>> {
    let own_namespace = namespace_of(release).unwrap_or_default().to_owned();
    let target = text(release, "/spec/targetNamespace");
    let namespace = target.unwrap_or(&own_namespace).to_owned();
    let name = text(release, "/spec/releaseName").map_or_else(
        || {
            target.map_or_else(
                || name_of(release).to_owned(),
                |target| format!("{target}-{}", name_of(release)),
            )
        },
        str::to_owned,
    );
    let chart = chart(walk, release, &own_namespace)?;
    let mut arguments = vec![
        "template".to_owned(),
        name,
        chart.display().to_string(),
        "--namespace".to_owned(),
        namespace.clone(),
        "--skip-tests".to_owned(),
    ];
    for version in API_VERSIONS {
        arguments.extend(["--api-versions".to_owned(), version.to_owned()]);
    }
    let folder = tempfile::tempdir_in(walk.work).context("creating a folder for a release")?;
    for file in values_files(walk, release, &own_namespace, folder.path())? {
        arguments.extend(["--values".to_owned(), file.display().to_string()]);
    }
    let output = walk.tools.run("helm", &arguments)?;
    if !output.success {
        return gap(format!("helm template failed for {}", label(release)));
    }
    let Ok(mut objects) = objects_in(&output.stdout) else {
        return gap(format!(
            "helm template wrote no YAML for {}",
            label(release)
        ));
    };
    let renderers = release
        .pointer("/spec/postRenderers")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    for renderer in renderers {
        objects = post_render(walk.tools, folder.path(), renderer, &objects, release)?;
    }
    Ok(objects
        .into_iter()
        .map(|object| in_namespace(object, &namespace))
        .collect())
}

pub fn label(release: &Value) -> String {
    format!(
        "HelmRelease {}/{}",
        namespace_of(release).unwrap_or_default(),
        name_of(release)
    )
}

fn chart<T: Tools>(walk: &mut Walk<'_, T>, release: &Value, namespace: &str) -> Step<PathBuf> {
    if let Some(reference) = release.pointer("/spec/chartRef") {
        return referenced_chart(walk, release, reference, namespace);
    }
    let (Some(name), Some(kind), Some(source)) = (
        text(release, "/spec/chart/spec/chart"),
        text(release, "/spec/chart/spec/sourceRef/kind"),
        text(release, "/spec/chart/spec/sourceRef/name"),
    ) else {
        return gap(format!("{} names no chart", label(release)));
    };
    if release.pointer("/spec/chart/spec/valuesFiles").is_some() {
        return gap(format!(
            "{} uses valuesFiles, which the map cannot render",
            label(release)
        ));
    }
    let source_namespace =
        text(release, "/spec/chart/spec/sourceRef/namespace").unwrap_or(namespace);
    let Some(found) = walk
        .object(SOURCES, kind, source_namespace, source)
        .cloned()
    else {
        return gap(format!(
            "{} needs {kind} {source_namespace}/{source}, which is not rendered",
            label(release)
        ));
    };
    match kind {
        "GitRepository" => {
            let folder = walk.source_folder(&found)?;
            match below(&folder.path, name) {
                Some(path) if path.join("Chart.yaml").is_file() => Ok(path),
                _ => gap(format!(
                    "{} names chart {name}, which GitRepository {source_namespace}/{source} \
                     does not have",
                    label(release)
                )),
            }
        }
        "HelmRepository" => {
            let (Some(url), Some(version)) = (
                text(&found, "/spec/url"),
                text(release, "/spec/chart/spec/version"),
            ) else {
                return gap(format!("{} pins no chart version", label(release)));
            };
            cached_chart(
                walk,
                release,
                &RemoteChart {
                    name,
                    version: Some(version),
                    url,
                    digest: None,
                },
            )
        }
        _ => gap(format!(
            "{} takes its chart from a {kind}, which the map cannot read",
            label(release)
        )),
    }
}

fn referenced_chart<T: Tools>(
    walk: &Walk<'_, T>,
    release: &Value,
    reference: &Value,
    namespace: &str,
) -> Step<PathBuf> {
    let kind = text(reference, "/kind").unwrap_or_default();
    let name = text(reference, "/name").unwrap_or_default();
    let namespace = text(reference, "/namespace").unwrap_or(namespace);
    if kind != "OCIRepository" {
        return gap(format!(
            "{} takes its chart from a {kind}, which the map cannot read",
            label(release)
        ));
    }
    let Some(found) = walk.object(SOURCES, kind, namespace, name) else {
        return gap(format!(
            "{} needs OCIRepository {namespace}/{name}, which is not rendered",
            label(release)
        ));
    };
    let (Some(url), Some(digest)) = (text(found, "/spec/url"), text(found, "/spec/ref/digest"))
    else {
        return gap(format!("OCIRepository {namespace}/{name} pins no digest"));
    };
    let chart = RemoteChart {
        name: url.rsplit('/').next().unwrap_or_default(),
        version: text(found, "/spec/ref/tag"),
        url,
        digest: Some(digest),
    };
    cached_chart(walk, release, &chart)
}

fn cached_chart<T: Tools>(
    walk: &Walk<'_, T>,
    release: &Value,
    chart: &RemoteChart<'_>,
) -> Step<PathBuf> {
    let request = walk.request;
    charts::archive(walk.tools, &request.chart_cache, request.charts, chart)
        .map_err(|stop| stop.in_part(&label(release)))
}

/// The values in the order in which Flux joins them: `valuesFrom`, then `values`.
fn values_files<T: Tools>(
    walk: &Walk<'_, T>,
    release: &Value,
    namespace: &str,
    folder: &Path,
) -> Step<Vec<PathBuf>> {
    let mut files = Vec::new();
    let references = release
        .pointer("/spec/valuesFrom")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    for (index, reference) in references.iter().enumerate() {
        let kind = text(reference, "/kind").unwrap_or_default();
        let name = text(reference, "/name").unwrap_or_default();
        let key = text(reference, "/valuesKey").unwrap_or(DEFAULT_VALUES_KEY);
        let values = walk
            .object("", kind, namespace, name)
            .filter(|_| kind == "ConfigMap" && text(reference, "/targetPath").is_none())
            .and_then(|object| object.get("data")?.get(key)?.as_str());
        if let Some(values) = values {
            files.push(write(folder, &format!("values-{index}.yaml"), values)?);
        } else if reference.get("optional").and_then(Value::as_bool) != Some(true) {
            return gap(format!(
                "{} takes values from {kind} {namespace}/{name}, which the map cannot read",
                label(release)
            ));
        }
    }
    let own = release.pointer("/spec/values").cloned();
    let own = own.unwrap_or_else(|| Value::Object(Map::new()));
    files.push(write(folder, "values.json", &own.to_string())?);
    Ok(files)
}

fn post_render(
    tools: &impl Tools,
    folder: &Path,
    renderer: &Value,
    objects: &[Value],
    release: &Value,
) -> Step<Vec<Value>> {
    let work = tempfile::tempdir_in(folder).context("creating a folder for a post-renderer")?;
    let mut kustomization = Map::from_iter([("resources".to_owned(), json!(["objects.yaml"]))]);
    for field in POST_RENDERER_FIELDS {
        if let Some(value) = renderer.get("kustomize").and_then(|found| found.get(field)) {
            kustomization.insert(field.to_owned(), value.clone());
        }
    }
    let documents: Vec<String> = objects.iter().map(ToString::to_string).collect();
    write(work.path(), "objects.yaml", &documents.join("\n---\n"))?;
    write(
        work.path(),
        "kustomization.yaml",
        &Value::Object(kustomization).to_string(),
    )?;
    let output = tools.run(
        "kustomize",
        &["build".to_owned(), work.path().display().to_string()],
    )?;
    match objects_in(&output.stdout) {
        Ok(objects) if output.success => Ok(objects),
        _ => gap(format!("a post-renderer failed for {}", label(release))),
    }
}

pub fn write(folder: &Path, name: &str, text: &str) -> Result<PathBuf> {
    let path = folder.join(name);
    fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}
