use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use include_dir::{Dir, DirEntry, include_dir};

use super::render::RenderedFiles;

static AGENT_SKILLS: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/../agent-skills/skills");

/// Skills from `agent-skills/skills/` that every generated product receives, byte for byte.
pub const RENDERED_SKILLS: &[&str] = &[
    "baukit-alert-triage",
    "baukit-correct",
    "baukit-docs",
    "baukit-factory",
    "baukit-fix-review",
    "baukit-log-analysis",
    "baukit-metrics-analysis",
    "baukit-orchestrate",
    "baukit-plan",
    "baukit-postmortem",
    "baukit-review",
    "baukit-ship",
    "baukit-simulation",
];

/// Skill subdirectories products do not receive: baukit's own recorded eval cases.
pub const UNRENDERED_SKILL_DIRS: &[&str] = &["evals"];

/// Product directories each rendered skill is copied into.
pub const SKILL_ROOTS: &[&str] = &[".claude/skills", ".agents/skills"];

pub(crate) fn add_agent_skills(rendered: &mut RenderedFiles) -> Result<()> {
    for skill in RENDERED_SKILLS {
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
