//! The profiles of every `Cargo.toml` and which manifests are the root of a workspace.

use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use toml::de::{DeTable, DeValue};

use super::{
    EVERY_PACKAGE, OverflowProblem, PackageTarget, Place, Problem, RELEASE, SETTING, disabled,
};
use crate::check::{relative, walk};

/// A profile entry that turns the checks off, for one package or, without a name, for the whole
/// workspace.
pub(super) struct Disabled {
    pub(super) package: Option<String>,
    pub(super) line: usize,
}

struct Manifest {
    path: String,
    directory: PathBuf,
    package: Option<String>,
    /// The workspace's `exclude`, when the manifest has a `[workspace]` table.
    workspace: Option<Vec<PathBuf>>,
    joins_another_workspace: bool,
    /// The value of the setting under `[profile.release]`.
    release: Option<bool>,
    disabled: Vec<Disabled>,
}

pub(super) struct Manifests(Vec<Manifest>);

impl Manifests {
    pub(super) fn load(root: &Path) -> Result<Self> {
        let mut manifests = Vec::new();
        for path in walk::files(root, |path| walk::file_name(path) == "Cargo.toml")? {
            if let Some(source) = walk::read_text(&path)? {
                manifests.push(Manifest::parse(root, &path, &source)?);
            }
        }
        Ok(Self(manifests))
    }

    /// Cargo reads profiles only from the root of a workspace, so only roots need the setting.
    pub(super) fn missing_settings(&self) -> impl Iterator<Item = OverflowProblem> + '_ {
        self.0
            .iter()
            .filter(|manifest| manifest.release.is_none() && self.is_root(manifest))
            .map(|manifest| {
                Problem::new(
                    RELEASE,
                    PackageTarget::new(manifest.package_or_all()),
                    Place::file(&manifest.path),
                    format!(
                        "the release build does not stop on an integer overflow; add `{SETTING} = true` under `[profile.release]`"
                    ),
                )
            })
    }

    pub(super) fn disabled(&self) -> impl Iterator<Item = OverflowProblem> + '_ {
        self.0.iter().flat_map(|manifest| {
            manifest.disabled.iter().map(|off| {
                let package = off.package.as_deref();
                disabled(
                    package.unwrap_or_else(|| manifest.package_or_all()),
                    &manifest.path,
                    off.line,
                )
            })
        })
    }

    fn is_root(&self, manifest: &Manifest) -> bool {
        manifest.workspace.is_some()
            || !(manifest.joins_another_workspace
                || self
                    .0
                    .iter()
                    .any(|workspace| workspace.contains(&manifest.directory)))
    }
}

impl Manifest {
    fn parse(root: &Path, path: &Path, source: &str) -> Result<Self> {
        let shown = relative(root, path);
        let table = parse(source, &shown)?;
        let package = table
            .get("package")
            .and_then(|value| as_table(value.get_ref()));
        let directory = path.parent().unwrap_or(root).to_path_buf();
        let workspace = table
            .get("workspace")
            .and_then(|value| as_table(value.get_ref()))
            .map(|workspace| excluded(workspace, &directory));
        Ok(Self {
            path: shown,
            directory,
            package: package
                .and_then(|package| package.get("name"))
                .and_then(|name| name.get_ref().as_str())
                .map(str::to_owned),
            workspace,
            joins_another_workspace: package
                .is_some_and(|package| package.contains_key("workspace")),
            release: release_setting(&table),
            disabled: disabled_in(&table, source),
        })
    }

    fn package_or_all(&self) -> &str {
        self.package.as_deref().unwrap_or(EVERY_PACKAGE)
    }

    fn contains(&self, directory: &Path) -> bool {
        self.workspace.as_ref().is_some_and(|excluded| {
            directory.starts_with(&self.directory)
                && !excluded.iter().any(|path| directory.starts_with(path))
        })
    }
}

/// The entries of `[profile.*]` in a manifest or a Cargo config file that turn the checks off.
pub(super) fn disabled_profiles(source: &str, shown: &str) -> Result<Vec<Disabled>> {
    Ok(disabled_in(&parse(source, shown)?, source))
}

fn parse<'a>(source: &'a str, shown: &str) -> Result<DeTable<'a>> {
    DeTable::parse(source)
        .map(toml::Spanned::into_inner)
        .map_err(|error| anyhow!("cannot parse {shown}: {error}"))
}

fn as_table<'a, 'i>(value: &'a DeValue<'i>) -> Option<&'a DeTable<'i>> {
    match value {
        DeValue::Table(table) => Some(table),
        _ => None,
    }
}

fn excluded(workspace: &DeTable<'_>, directory: &Path) -> Vec<PathBuf> {
    let Some(DeValue::Array(paths)) = workspace.get("exclude").map(toml::Spanned::get_ref) else {
        return Vec::new();
    };
    paths
        .iter()
        .filter_map(|path| path.get_ref().as_str())
        .map(|path| directory.join(path))
        .collect()
}

fn release_setting(table: &DeTable<'_>) -> Option<bool> {
    let profiles = as_table(table.get("profile")?.get_ref())?;
    let release = as_table(profiles.get("release")?.get_ref())?;
    release.get(SETTING)?.get_ref().as_bool()
}

fn disabled_in(table: &DeTable<'_>, source: &str) -> Vec<Disabled> {
    let mut found = Vec::new();
    let profiles = table
        .get("profile")
        .and_then(|value| as_table(value.get_ref()));
    for profile in profiles.into_iter().flat_map(|profiles| profiles.values()) {
        let Some(profile) = as_table(profile.get_ref()) else {
            continue;
        };
        let build = profile
            .get("build-override")
            .and_then(|value| as_table(value.get_ref()));
        for entries in [Some(profile), build].into_iter().flatten() {
            found.extend(disabled_line(entries, source).map(|line| Disabled {
                package: None,
                line,
            }));
        }
        let packages = profile
            .get("package")
            .and_then(|value| as_table(value.get_ref()));
        for (package, entries) in packages.into_iter().flatten() {
            let line =
                as_table(entries.get_ref()).and_then(|entries| disabled_line(entries, source));
            found.extend(line.map(|line| Disabled {
                package: Some(package.get_ref().to_string()),
                line,
            }));
        }
    }
    found
}

fn disabled_line(entries: &DeTable<'_>, source: &str) -> Option<usize> {
    let value = entries.get(SETTING)?;
    if value.get_ref().as_bool() != Some(false) {
        return None;
    }
    let before = source.get(..value.span().start)?;
    Some(before.matches('\n').count() + 1)
}
