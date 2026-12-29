//! Turns a Flux `GitRepository` into a folder, from local checkouts only.

use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde_json::Value;

use super::{
    RenderRequest, Revisions,
    step::{Step, Stop, below, gap},
};
use crate::{
    platform::lock::{Lock, is_revision},
    policy::{ToolOutput, Tools, name_of, namespace_of},
};

const DEFAULT_BRANCH: &str = "master";
const BRANCHES: &str = "refs/heads/";
const TAGS: &str = "refs/tags/";

/// A folder with the files of a source.
#[derive(Debug, Clone)]
pub struct SourceFolder {
    /// `None` for the GitOps repository itself.
    pub repository: Option<String>,
    pub path: PathBuf,
}

pub struct Sources<'a, T> {
    request: &'a RenderRequest,
    tools: &'a T,
    work: &'a Path,
    /// The files of the GitOps repository, without what Git ignores.
    root: PathBuf,
    /// The URL under which the cluster fetches the GitOps repository.
    pub root_repository: Option<String>,
    exported: BTreeMap<(String, String), PathBuf>,
    pub lock: Lock,
}

impl<'a, T: Tools> Sources<'a, T> {
    pub fn new(request: &'a RenderRequest, tools: &'a T, work: &'a Path) -> Result<Self> {
        let root = work.join("root");
        copy_worktree(tools, &request.root, &root)?;
        Ok(Self {
            request,
            tools,
            work,
            root,
            root_repository: None,
            exported: BTreeMap::new(),
            lock: Lock::default(),
        })
    }

    pub fn root(&self) -> SourceFolder {
        SourceFolder {
            repository: None,
            path: self.root.clone(),
        }
    }

    /// The files of `source`, with those of the repositories it includes. `find` looks up another
    /// `GitRepository` by namespace and name.
    pub fn folder(
        &mut self,
        source: &Value,
        find: &impl Fn(&str, &str) -> Option<Value>,
    ) -> Step<SourceFolder> {
        let folder = self.own_files(source)?;
        let includes = source
            .pointer("/spec/include")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        if includes.is_empty() {
            return Ok(folder);
        }
        let namespace = namespace_of(source).unwrap_or_default();
        let joined = self
            .work
            .join("joined")
            .join(namespace)
            .join(name_of(source));
        if joined.is_dir() {
            return Ok(SourceFolder {
                path: joined,
                ..folder
            });
        }
        let mut parts = Vec::new();
        for include in includes {
            let (from, to) = self.included(namespace, include, find)?;
            let Some(target) = below(&joined, &to) else {
                return gap(format!(
                    "{} includes files outside of itself",
                    label(source)
                ));
            };
            parts.push((from, target));
        }
        copy_tree(&folder.path, &joined)?;
        for (from, target) in parts {
            copy_tree(&from, &target)?;
        }
        Ok(SourceFolder {
            path: joined,
            ..folder
        })
    }

    fn included(
        &mut self,
        namespace: &str,
        include: &Value,
        find: &impl Fn(&str, &str) -> Option<Value>,
    ) -> Step<(PathBuf, String)> {
        let name = text(include, "/repository/name").unwrap_or_default();
        let Some(source) = find(namespace, name) else {
            return gap(format!(
                "GitRepository {namespace}/{name} is included but not rendered"
            ));
        };
        let folder = self.own_files(&source)?;
        let from = text(include, "/fromPath").unwrap_or(".");
        match below(&folder.path, from) {
            Some(path) if path.is_dir() => {
                let to = text(include, "/toPath").unwrap_or(name).to_owned();
                Ok((path, to))
            }
            _ => gap(format!("{} has no folder {from}", label(&source))),
        }
    }

    fn own_files(&mut self, source: &Value) -> Step<SourceFolder> {
        let Some(repository) = text(source, "/spec/url").map(repository_of) else {
            return gap(format!("{} has no url", label(source)));
        };
        if self.root_repository.as_ref() == Some(&repository) {
            return Ok(self.root());
        }
        let name = repository.rsplit('/').next().unwrap_or_default();
        let checkout = match below(&self.request.checkouts, name) {
            Some(path) if path.is_dir() => Some(path),
            _ => None,
        };
        let path = if let Some(commit) = text(source, "/spec/ref/commit") {
            let cached = below(&self.request.chart_cache, &format!("{name}-{commit}"));
            match (cached, &checkout) {
                (Some(cached), _) if cached.is_dir() => cached,
                (_, Some(checkout)) => self.export(&repository, checkout, commit)?,
                _ => return gap(no_checkout(&repository)),
            }
        } else {
            let Some(reference) = reference_of(source) else {
                return gap(format!(
                    "{} picks its revision by a version range",
                    label(source)
                ));
            };
            let revision = self.revision(&repository, checkout.as_deref(), &reference)?;
            let Some(checkout) = checkout else {
                return gap(no_checkout(&repository));
            };
            self.export(&repository, &checkout, &revision)?
        };
        Ok(SourceFolder {
            repository: Some(repository),
            path,
        })
    }

    /// The locked revision or a new one, as the request asks. Every revision in use ends up in the
    /// new lock, also when its files cannot be read.
    fn revision(
        &mut self,
        repository: &str,
        checkout: Option<&Path>,
        reference: &str,
    ) -> Step<String> {
        if let Some(known) = self.lock.revision(repository, reference) {
            return Ok(known.to_owned());
        }
        let locked = self.request.lock.revision(repository, reference);
        let newest = match (self.request.revisions, locked) {
            (Revisions::Locked, None) => {
                return gap(format!("{repository} at {reference} is not locked"));
            }
            (Revisions::Locked | Revisions::AddMissing, Some(_)) => None,
            (Revisions::AddMissing, None) | (Revisions::Newest, _) => match checkout {
                Some(checkout) => self.newest(checkout, reference)?,
                None => None,
            },
        };
        let Some(revision) = newest.or_else(|| locked.map(str::to_owned)) else {
            return gap(checkout.map_or_else(
                || no_checkout(repository),
                |_| format!("the checkout of {repository} has no {reference}"),
            ));
        };
        self.lock.set(repository, reference, &revision);
        Ok(revision)
    }

    fn newest(&self, checkout: &Path, reference: &str) -> Result<Option<String>> {
        let local = reference.strip_prefix(BRANCHES).map_or_else(
            || reference.to_owned(),
            |branch| format!("refs/remotes/origin/{branch}"),
        );
        let output = self.git(
            checkout,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{local}^{{commit}}"),
            ],
        )?;
        let revision = output.stdout.trim();
        Ok((output.success && is_revision(revision)).then(|| revision.to_owned()))
    }

    fn export(&mut self, repository: &str, checkout: &Path, revision: &str) -> Step<PathBuf> {
        let key = (repository.to_owned(), revision.to_owned());
        if let Some(path) = self.exported.get(&key) {
            return Ok(path.clone());
        }
        if !is_revision(revision) {
            return gap(format!("{repository} is pinned to no commit hash"));
        }
        let folder = self.work.join(format!("source-{}", self.exported.len()));
        let archive = folder.with_extension("tar");
        let output = self.git(
            checkout,
            &[
                "archive",
                "--format=tar",
                &format!("--output={}", archive.display()),
                revision,
            ],
        )?;
        if !output.success {
            return gap(format!(
                "the checkout of {repository} has no commit {revision}"
            ));
        }
        fs::create_dir_all(&folder).context("creating a source folder")?;
        let unpacked = self.tools.run(
            "tar",
            &[
                "-xf".to_owned(),
                archive.display().to_string(),
                "-C".to_owned(),
                folder.display().to_string(),
            ],
        )?;
        fs::remove_file(&archive).context("removing a source archive")?;
        if !unpacked.success {
            return Err(Stop::Failed(anyhow::anyhow!(
                "unpacking {repository} at {revision} failed"
            )));
        }
        self.exported.insert(key, folder.clone());
        Ok(folder)
    }

    fn git(&self, folder: &Path, arguments: &[&str]) -> Result<ToolOutput> {
        git(self.tools, folder, arguments)
    }
}

fn git(tools: &impl Tools, folder: &Path, arguments: &[&str]) -> Result<ToolOutput> {
    let folder = folder.display().to_string();
    let arguments: Vec<String> = ["-C", &folder]
        .iter()
        .chain(arguments)
        .map(ToString::to_string)
        .collect();
    tools.run("git", &arguments)
}

fn no_checkout(repository: &str) -> String {
    format!("{repository} has no local checkout")
}

fn label(source: &Value) -> String {
    format!(
        "GitRepository {}/{}",
        namespace_of(source).unwrap_or_default(),
        name_of(source)
    )
}

pub fn text<'a>(object: &'a Value, pointer: &str) -> Option<&'a str> {
    object
        .pointer(pointer)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

/// `host/owner/name`, the same for every way to write the URL of a repository.
pub fn repository_of(url: &str) -> String {
    let (host, path) = match url.split_once("://") {
        Some((_, rest)) => rest.split_once('/').unwrap_or((rest, "")),
        None => url.split_once(':').unwrap_or(("", url)),
    };
    let host = host.rsplit('@').next().unwrap_or_default();
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    format!("{host}/{path}")
}

/// The full Git reference that Flux follows, or `None` for a version range.
fn reference_of(source: &Value) -> Option<String> {
    if let Some(name) = text(source, "/spec/ref/name") {
        return Some(name.to_owned());
    }
    if text(source, "/spec/ref/semver").is_some() {
        return None;
    }
    if let Some(tag) = text(source, "/spec/ref/tag") {
        return Some(format!("{TAGS}{tag}"));
    }
    let branch = text(source, "/spec/ref/branch").unwrap_or(DEFAULT_BRANCH);
    Some(format!("{BRANCHES}{branch}"))
}

/// Copies what Git tracks or would track, so an ignored file cannot change the map.
fn copy_worktree(tools: &impl Tools, from: &Path, to: &Path) -> Result<()> {
    let listed = git(
        tools,
        from,
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
    )?;
    anyhow::ensure!(
        listed.success,
        "{} is no Git checkout: {}",
        from.display(),
        listed.stderr.trim()
    );
    fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
    for name in listed.stdout.split('\0').filter(|name| !name.is_empty()) {
        let (Some(source), Some(target)) = (below(from, name), below(to, name)) else {
            continue;
        };
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).context("creating a folder of the GitOps copy")?;
        }
        match fs::symlink_metadata(&source) {
            Ok(found) if !found.is_dir() => copy_file(&source, &target)?,
            _ => {}
        }
    }
    Ok(())
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    if to.is_symlink() {
        fs::remove_file(to).with_context(|| format!("replacing {}", to.display()))?;
    }
    fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
    for entry in fs::read_dir(from).with_context(|| format!("reading {}", from.display()))? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            copy_file(&entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Copies a file, and a symbolic link as a link, so that kustomize still refuses one that leads out.
/// It replaces what is there instead of writing through a link.
fn copy_file(from: &Path, to: &Path) -> Result<()> {
    if fs::symlink_metadata(to).is_ok() {
        fs::remove_file(to).with_context(|| format!("replacing {}", to.display()))?;
    }
    let copied = if from.is_symlink() {
        fs::read_link(from).and_then(|target| symlink(target, to))
    } else {
        fs::copy(from, to).map(|_| ())
    };
    copied.with_context(|| format!("copying {}", from.display()))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn every_spelling_of_a_url_names_one_repository() {
        for url in [
            "ssh://git@git.example/acme/orders.git",
            "ssh://git@git.example/acme/orders",
            "https://git.example/acme/orders/",
            "git@git.example:acme/orders.git",
        ] {
            assert_eq!(repository_of(url), "git.example/acme/orders", "{url}");
        }
    }

    #[test]
    fn a_copied_tree_does_not_write_through_a_link() -> Result<()> {
        let work = tempfile::tempdir()?;
        let path = |name: &str| work.path().join(name);
        for (name, text) in [
            ("outside/kept", "old"),
            ("from/file", "new"),
            ("from/dir/kept", "new"),
        ] {
            let file = path(name);
            fs::create_dir_all(file.parent().context("a folder")?)?;
            fs::write(file, text)?;
        }
        fs::create_dir(path("to"))?;
        symlink(path("outside/kept"), path("to/file"))?;
        symlink(path("outside"), path("to/dir"))?;
        copy_tree(&path("from"), &path("to"))?;
        assert_eq!(fs::read_to_string(path("to/file"))?, "new");
        assert_eq!(fs::read_to_string(path("to/dir/kept"))?, "new");
        assert_eq!(fs::read_to_string(path("outside/kept"))?, "old");
        Ok(())
    }

    #[test]
    fn follows_the_order_in_which_flux_reads_a_reference() {
        let reference = |spec: Value| reference_of(&json!({"spec": {"ref": spec}}));
        assert_eq!(
            reference(json!({"branch": "main", "tag": "v1"})).as_deref(),
            Some("refs/tags/v1")
        );
        assert_eq!(
            reference(json!({"branch": "main"})).as_deref(),
            Some("refs/heads/main")
        );
        assert_eq!(reference(json!({"semver": ">=1", "tag": "v1"})), None);
        assert_eq!(
            reference_of(&json!({"spec": {}})).as_deref(),
            Some("refs/heads/master")
        );
    }
}
