use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use include_dir::{Dir, DirEntry, include_dir};

use super::render::RenderedFiles;
use crate::Components;

static AGENT_SKILLS: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/../agent-skills/skills");

/// Skills every generated product receives.
const PRODUCT_SKILLS: &[&str] = &[
    "baukit-add-endpoint",
    "baukit-add-integration",
    "baukit-alert-triage",
    "baukit-code-conformance",
    "baukit-correct",
    "baukit-critical-proofs",
    "baukit-docs",
    "baukit-factory",
    "baukit-fix-review",
    "baukit-flags",
    "baukit-log-analysis",
    "baukit-metrics-analysis",
    "baukit-model",
    "baukit-model-based-testing",
    "baukit-observability",
    "baukit-orchestrate",
    "baukit-plan",
    "baukit-postmortem",
    "baukit-quality-gates",
    "baukit-review",
    "baukit-security-testing",
    "baukit-ship",
    "baukit-simulation",
    "baukit-threat-model",
    "baukit-upgrade",
];

/// Skills for products with screens, web or mobile.
const CLIENT_SKILLS: &[&str] = &[
    "baukit-accessibility",
    "baukit-localization",
    "baukit-mirrored-domain-logic",
    "qa",
];

const MOBILE_SKILLS: &[&str] = &["baukit-offline-sync"];

/// Skill subdirectories products do not receive: baukit's own recorded eval cases.
pub const UNRENDERED_SKILL_DIRS: &[&str] = &["evals"];

/// Product directories each rendered skill is copied into.
pub const SKILL_ROOTS: &[&str] = &[".claude/skills", ".agents/skills"];

/// Skills from `agent-skills/skills/` that a product with `components` receives, byte for byte.
#[must_use]
pub fn rendered_skills(components: Components) -> Vec<&'static str> {
    let client: &[&str] = if components.web() || components.mobile() {
        CLIENT_SKILLS
    } else {
        &[]
    };
    let mobile: &[&str] = if components.mobile() {
        MOBILE_SKILLS
    } else {
        &[]
    };
    [PRODUCT_SKILLS, client, mobile].concat()
}

/// Names of every skill baukit ships, also the ones a product does not receive.
pub(crate) fn shipped_skills() -> impl Iterator<Item = &'static str> {
    AGENT_SKILLS
        .dirs()
        .filter_map(|directory| directory.path().file_name()?.to_str())
}

pub(crate) fn add_agent_skills(rendered: &mut RenderedFiles, components: Components) -> Result<()> {
    for skill in rendered_skills(components) {
        let directory = AGENT_SKILLS
            .get_dir(skill)
            .ok_or_else(|| anyhow!("agent-skills/skills is missing {skill}"))?;
        add_files(directory, rendered);
    }
    Ok(())
}

fn add_files(directory: &Dir<'_>, rendered: &mut RenderedFiles) {
    for entry in directory.entries() {
        match entry {
            DirEntry::Dir(child) if !is_unrendered(child) => add_files(child, rendered),
            DirEntry::Dir(_) => {}
            DirEntry::File(file) => insert_everywhere(file.path(), file.contents(), rendered),
        }
    }
}

fn is_unrendered(directory: &Dir<'_>) -> bool {
    directory
        .path()
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| UNRENDERED_SKILL_DIRS.contains(&name))
}

fn insert_everywhere(relative: &Path, contents: &[u8], rendered: &mut RenderedFiles) {
    for root in SKILL_ROOTS {
        rendered.insert(PathBuf::from(root).join(relative), contents.to_vec());
    }
}
