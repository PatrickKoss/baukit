//! `baukit platform architecture`: writes the map of a platform as a page and as JSON into its
//! GitOps repository, and checks that the committed files match a fresh render.

mod changes;
mod destinations;
mod drawing;
mod page;

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};

use super::{
    edges::{MAP_CONFIG_PATH, MapConfig, custom_resources, direct_calls},
    graph::{Graph, Source},
    lock::{LOCK_FILE, Lock},
    render::{ChartAccess, RenderRequest, Rendered, Revisions, render},
};
use crate::{architecture::png::Painter, policy::Tools, tools::Fetch};
pub use destinations::{destinations, destinations_rule};
pub use page::{Page, Picture, page};

/// The page, relative to the root of the GitOps repository.
pub const PAGE_PATH: &str = "docs/platform-architecture.md";
/// Every node and edge of the page with its evidence.
pub const JSON_PATH: &str = "docs/platform-architecture.json";
/// The edges that were seen in traffic, in the format of [`Graph`]. The map works without the file.
pub const OBSERVED_PATH: &str = "observed.json";
const CLUSTERS: &str = "clusters";
const WRITE_COMMAND: &str = "baukit platform architecture --write";

/// Which revisions of the apps `--write` puts into the lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Writes the files. The lock gains the repositories that it lacks.
    Write,
    /// Writes the files from the newest fetched commit of every app.
    Update,
    /// Compares the files with a render of the locked revisions.
    Check,
}

#[derive(Debug, Clone)]
pub struct MapRequest {
    /// The checkout of the GitOps repository.
    pub root: PathBuf,
    /// The folder of the cluster, such as `clusters/example`. `None` takes the only one.
    pub cluster: Option<String>,
    /// The folder with a checkout of every app. `None` is the parent of the root.
    pub checkouts: Option<PathBuf>,
    pub chart_cache: PathBuf,
    pub charts: ChartAccess,
    pub mode: Mode,
}

/// The files of one map.
#[derive(Debug)]
pub struct PlatformMap {
    pub graph: Graph,
    pub page: Page,
    pub lock: Lock,
    /// The path and the text of the rule with every declared destination, when the repository wants
    /// one.
    destinations: Option<(String, String)>,
    /// Why a repository or chart could not be fetched, when the map itself only says that it is
    /// missing.
    notes: Vec<String>,
}

impl PlatformMap {
    fn files(&self) -> Result<Vec<(&str, String)>> {
        let mut files = vec![
            (LOCK_FILE, self.lock.to_toml()?),
            (JSON_PATH, self.graph.to_json()?),
            (PAGE_PATH, self.page.text.clone()),
        ];
        let rule = self.destinations.as_ref();
        files.extend(rule.map(|(path, text)| (path.as_str(), text.clone())));
        Ok(files)
    }
}

/// Draws the map of the cluster.
///
/// # Errors
///
/// Fails when the cluster does not render, a kind of custom resource is unknown, or
/// `platform-map.toml`, `platform-map.lock` or `observed.json` does not parse.
pub fn draw(request: &MapRequest, tools: &impl Tools) -> Result<PlatformMap> {
    let root = request
        .root
        .canonicalize()
        .with_context(|| format!("finding {}", request.root.display()))?;
    let cluster = cluster(&root, request.cluster.as_deref())?;
    let checkouts = match &request.checkouts {
        Some(checkouts) => checkouts.clone(),
        None => root.parent().unwrap_or(&root).to_owned(),
    };
    let mut wanted = RenderRequest {
        chart_cache: request.root.join(&request.chart_cache),
        checkouts,
        charts: request.charts,
        lock: Lock::read(&root)?,
        revisions: match request.mode {
            Mode::Write => Revisions::AddMissing,
            Mode::Update => Revisions::Newest,
            Mode::Check => Revisions::Locked,
        },
        cluster,
        root,
    };
    let mut fetched = None;
    if request.mode != Mode::Check || request.charts == ChartAccess::Fetch {
        let rendered = render(&wanted, tools)?;
        wanted.lock = rendered.lock;
        fetched = Some(rendered.gaps);
    }
    wanted.charts = ChartAccess::Cached;
    wanted.revisions = Revisions::Locked;
    let rendered = render(&wanted, tools)?;
    let notes = fetched
        .unwrap_or_default()
        .difference(&rendered.gaps)
        .map(|gap| format!("note: {gap}"))
        .collect();
    let scope = wanted.cluster.rsplit('/').next().unwrap_or_default();
    let (graph, config) = join(&wanted.root, &rendered, scope)?;
    let destinations = match &config.destinations_rule {
        Some(path) => Some((path.clone(), destinations_rule(&graph)?)),
        None => None,
    };
    Ok(PlatformMap {
        destinations,
        page: page(&graph, &config),
        graph,
        lock: rendered.lock,
        notes,
    })
}

fn cluster(root: &Path, wanted: Option<&str>) -> Result<String> {
    if let Some(cluster) = wanted {
        return Ok(cluster
            .trim_start_matches("./")
            .trim_end_matches('/')
            .to_owned());
    }
    let folder = root.join(CLUSTERS);
    let entries =
        fs::read_dir(&folder).with_context(|| format!("looking for {}", folder.display()))?;
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry.with_context(|| format!("reading {}", folder.display()))?;
        if entry.path().is_dir() {
            found.push(format!(
                "{CLUSTERS}/{}",
                entry.file_name().to_string_lossy()
            ));
        }
    }
    found.sort();
    match found.as_slice() {
        [only] => Ok(only.clone()),
        _ => anyhow::bail!(
            "{} has {} folders, so name the cluster with --cluster: {}",
            folder.display(),
            found.len(),
            found.join(", ")
        ),
    }
}

fn join(root: &Path, rendered: &Rendered, scope: &str) -> Result<(Graph, MapConfig)> {
    let config = match read(&root.join(MAP_CONFIG_PATH))? {
        Some(text) => MapConfig::from_toml(&text)?,
        None => MapConfig::built_in()?,
    };
    let mut graphs = vec![
        direct_calls(rendered, &config, scope)?,
        custom_resources(rendered, &config, scope)?,
    ];
    if let Some(text) = read(&root.join(OBSERVED_PATH))? {
        let observed = Graph::from_json(&text).with_context(|| format!("in {OBSERVED_PATH}"))?;
        ensure!(
            observed.source() == Source::Observed,
            "{OBSERVED_PATH} holds a map that was not observed"
        );
        graphs.push(observed);
    }
    Ok((Graph::merge(graphs)?, config))
}

fn read(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

/// Writes the page, the JSON file, the lock and the rule with the declared destinations, or compares
/// them with a fresh map.
///
/// Returns the report lines and whether the check failed.
///
/// # Errors
///
/// Fails like [`draw`], or when a file cannot be read or written.
pub fn run(map: &PlatformMap, root: &Path, mode: Mode) -> Result<(Vec<String>, bool)> {
    let files = map.files()?;
    let mut lines = map.notes.clone();
    if mode == Mode::Check {
        let findings = findings(root, map, &files)?;
        let failed = !findings.is_empty();
        lines.extend(findings);
        lines.push(if failed {
            format!("run `{WRITE_COMMAND}` and commit the files")
        } else {
            format!("{PAGE_PATH} is current")
        });
        return Ok((lines, failed));
    }
    for (path, text) in files {
        lines.push(write(root, path, &text)?);
    }
    Ok((lines, false))
}

/// Writes one file of the GitOps repository and returns the report line.
pub(super) fn write(root: &Path, path: &str, text: &str) -> Result<String> {
    let target = root.join(path);
    let parent = target.parent().unwrap_or(root);
    fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)
        .with_context(|| format!("creating a temporary file in {}", parent.display()))?;
    io::Write::write_all(&mut temp, text.as_bytes())
        .with_context(|| format!("writing {}", target.display()))?;
    temp.persist(&target)
        .map_err(|error| error.error)
        .with_context(|| format!("writing {}", target.display()))?;
    Ok(format!("wrote {path}"))
}

/// Draws every picture of the page as a PNG file into `out`.
///
/// # Errors
///
/// Fails when the drawing program or the font cannot be installed, a file cannot be written, or a
/// picture is too large to read.
pub fn export_pictures(
    page: &Page,
    out: &Path,
    tools_folder: &Path,
    tools: &impl Tools,
    fetch: &impl Fetch,
) -> Result<Vec<String>> {
    let painter = Painter::new(tools_folder, tools, fetch)?;
    fs::create_dir_all(out).with_context(|| format!("creating {}", out.display()))?;
    let mut lines = Vec::new();
    for picture in &page.pictures {
        let path = out.join(format!("{}.png", picture.name));
        painter.draw(&picture.mermaid, &path)?;
        lines.push(format!("drew {}", path.display()));
    }
    Ok(lines)
}

fn findings(root: &Path, map: &PlatformMap, files: &[(&str, String)]) -> Result<Vec<String>> {
    let mut lines = Vec::new();
    for (path, fresh) in files {
        match read(&root.join(path))? {
            Some(committed) if committed == *fresh => {}
            Some(committed) if *path == JSON_PATH => {
                lines.push(format!("{path} is stale"));
                lines.extend(match Graph::from_json(&committed) {
                    Ok(committed) => changes::between(&committed, &map.graph),
                    Err(error) => vec![format!("{path} is no platform map: {error:#}")],
                });
            }
            Some(_) => lines.push(format!("{path} is stale")),
            None => lines.push(format!("{path} is missing")),
        }
    }
    Ok(lines)
}

#[cfg(test)]
mod tests;
