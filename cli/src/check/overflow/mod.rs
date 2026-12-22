//! An integer overflow has to stop the program in every build. Cargo turns the check off in release
//! builds, so each workspace turns it on, and nothing may turn it off again.

use std::{collections::BTreeSet, fmt, path::Path};

use anyhow::Result;
use serde::Deserialize;

use self::manifest::Manifests;
use super::{
    CheckConfig, CheckContext, Finding, Rule,
    exceptions::{Place, Problem, Section},
    relative, walk,
};

mod flags;
mod manifest;

const NAME: &str = "overflow";
const RELEASE: &str = "overflow-release";
const DISABLED: &str = "overflow-disabled";
/// The target of a finding about every package of a workspace.
const EVERY_PACKAGE: &str = "*";
const SETTING: &str = "overflow-checks";

/// `[overflow]` has no keys of its own.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct OverflowSection {}

impl Section for OverflowSection {
    const CHECK: &'static str = NAME;
    const RULES: &'static [&'static str] = &[RELEASE, DISABLED];
    type Target = PackageTarget;
}

/// What a waiver names: `package = "image-decoder"`, or `package = "*"` for a whole workspace.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageTarget {
    pub package: String,
}

impl PackageTarget {
    fn new(package: &str) -> Self {
        Self {
            package: package.to_owned(),
        }
    }
}

impl fmt::Display for PackageTarget {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "package `{}`", self.package)
    }
}

type OverflowProblem = Problem<PackageTarget>;

pub struct Overflow;

impl Rule for Overflow {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let settings = &context.config.overflow;
        let mut problems = Vec::new();
        if settings.runs(RELEASE) || settings.runs(DISABLED) {
            let manifests = Manifests::load(context.root)?;
            problems.extend(manifests.missing_settings());
            problems.extend(manifests.disabled());
        }
        if settings.runs(DISABLED) {
            problems.extend(disabled_outside_manifests(context.root)?);
        }
        Ok(settings.findings(problems))
    }

    fn exceptions(&self, config: &CheckConfig, unused_waivers: usize) -> Option<String> {
        config.overflow.summary(unused_waivers)
    }
}

fn disabled_outside_manifests(root: &Path) -> Result<Vec<OverflowProblem>> {
    let mut problems = Vec::new();
    for path in walk::files(root, flags::reads)? {
        let Some(source) = walk::read_text(&path)? else {
            continue;
        };
        let shown = relative(root, &path);
        let mut lines = BTreeSet::new();
        if flags::is_cargo_config(&path) {
            for off in manifest::disabled_profiles(&source, &shown)? {
                lines.insert(off.line);
                problems.push(disabled(
                    off.package.as_deref().unwrap_or(EVERY_PACKAGE),
                    &shown,
                    off.line,
                ));
            }
        }
        problems.extend(
            flags::disabling_lines(&source)
                .filter(|line| !lines.contains(line))
                .map(|line| disabled(EVERY_PACKAGE, &shown, line)),
        );
    }
    Ok(problems)
}

fn disabled(package: &str, path: &str, line: usize) -> OverflowProblem {
    Problem::new(
        DISABLED,
        PackageTarget::new(package),
        Place::line(path, line),
        format!(
            "turns `{SETTING}` off, so an overflow gives a wrong number instead of an error; remove it, and write `wrapping_*`, `checked_*` or `saturating_*` where the code wants another result"
        ),
    )
}

#[cfg(test)]
mod tests;
