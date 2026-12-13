use std::{fs, path::Path};

use anyhow::{Context, Result};

use super::{AGENTS_FILE, CLAUDE_FILE, NAME};
use crate::{
    SKILL_ROOTS,
    check::{
        Finding,
        docs::links::{link_targets, resolve},
        relative, walk,
    },
    generate::shipped_skills,
};

/// Where baukit itself keeps the skills.
const SKILL_SOURCE: &str = "agent-skills/skills";
const SKILL_FILE: &str = "SKILL.md";
const SKILL_PREFIX: &str = "baukit-";
const SKILL_WORD: &str = "skill";
const AGENT_DIRECTORIES: &[&str] = &[".claude/", ".agents/"];

pub(super) fn check(root: &Path, claude: &str) -> Result<Vec<Finding>> {
    let mut findings = missing_skills(root, claude);
    findings.extend(outside_links(claude));
    findings.extend(outside_symlinks(root)?);
    Ok(findings)
}

fn missing_skills(root: &Path, text: &str) -> Vec<Finding> {
    let shipped: Vec<&str> = shipped_skills().collect();
    let mut findings = Vec::new();
    for (index, line) in text.lines().enumerate() {
        for skill in named_skills(line, &shipped) {
            if let Some(missing) = missing_from(root, skill) {
                findings.push(
                    Finding::error(
                        NAME,
                        CLAUDE_FILE,
                        format!("names the skill `{skill}`, missing from {missing}; render it with the template or drop the sentence"),
                    )
                    .at_line(index + 1),
                );
            }
        }
    }
    findings
}

/// The code spans of `line` that name a skill: a skill baukit ships, or any name the text calls a
/// skill.
fn named_skills<'line>(line: &'line str, shipped: &[&str]) -> Vec<&'line str> {
    let parts: Vec<&str> = line.split('`').collect();
    parts
        .iter()
        .enumerate()
        .filter(|(index, _)| index % 2 == 1)
        .filter_map(|(index, span)| {
            let name = span.trim_start_matches('/');
            let is_name = !name.is_empty()
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
            let called_skill = parts
                .get(index + 1)
                .is_some_and(|after| starts_with_skill_word(after));
            let is_shipped = name.starts_with(SKILL_PREFIX) && shipped.contains(&name);
            (is_name && (called_skill || is_shipped)).then_some(name)
        })
        .collect()
}

fn starts_with_skill_word(after: &str) -> bool {
    after
        .trim_start()
        .strip_prefix(SKILL_WORD)
        .is_some_and(|rest| !rest.starts_with(|next: char| next.is_alphanumeric()))
}

fn missing_from(root: &Path, skill: &str) -> Option<String> {
    if has_skill(root, SKILL_SOURCE, skill) {
        return None;
    }
    let missing: Vec<String> = SKILL_ROOTS
        .iter()
        .filter(|directory| !has_skill(root, directory, skill))
        .map(|directory| format!("`{directory}`"))
        .collect();
    (!missing.is_empty()).then(|| missing.join(" and "))
}

fn has_skill(root: &Path, directory: &str, skill: &str) -> bool {
    root.join(directory).join(skill).join(SKILL_FILE).is_file()
}

fn outside_links(text: &str) -> Vec<Finding> {
    text.lines()
        .enumerate()
        .flat_map(|(index, line)| {
            link_targets(line)
                .into_iter()
                .filter(|target| target.starts_with('~') || resolve(Path::new(""), target).is_none())
                .map(move |target| {
                    Finding::error(
                        NAME,
                        CLAUDE_FILE,
                        format!("the link to `{target}` leaves the repository; another checkout does not have that file"),
                    )
                    .at_line(index + 1)
                })
        })
        .collect()
}

/// Symlinks that agents read and that point out of the repository, such as a skill linked to a
/// baukit checkout. They are broken for everyone else.
fn outside_symlinks(root: &Path) -> Result<Vec<Finding>> {
    let mut findings = Vec::new();
    for link in walk::symlinks(root)? {
        let path = relative(root, &link);
        let read_by_agents = path == CLAUDE_FILE
            || path == AGENTS_FILE
            || AGENT_DIRECTORIES
                .iter()
                .any(|directory| path.starts_with(directory));
        if !read_by_agents {
            continue;
        }
        let target = fs::read_link(&link)
            .with_context(|| format!("failed to read the symlink {}", link.display()))?;
        let directory = Path::new(&path).parent().unwrap_or_else(|| Path::new(""));
        if target.is_absolute() || resolve(directory, &target.to_string_lossy()).is_none() {
            findings.push(Finding::error(
                NAME,
                path,
                format!(
                    "links to `{}` outside the repository; commit a copy instead, which `agent-skills/install.sh --copy` writes for a baukit skill",
                    target.display()
                ),
            ));
        }
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    fn messages(root: &Path, claude: &str) -> Result<Vec<String>> {
        Ok(check(root, claude)?
            .iter()
            .map(ToString::to_string)
            .collect())
    }

    fn add_skill(root: &Path, directory: &str, skill: &str) -> Result<()> {
        let target = root.join(directory).join(skill);
        fs::create_dir_all(&target)?;
        fs::write(target.join(SKILL_FILE), "---\n")?;
        Ok(())
    }

    #[test]
    fn a_named_skill_must_exist_for_both_agents() -> Result<()> {
        let root = tempfile::tempdir()?;
        let claude = "Use the `house-style` skill and `/baukit-plan`.\n\nThe `qa` lane and `baukit-core` are no skills.\n";
        assert_eq!(
            messages(root.path(), claude)?,
            [
                "agent-docs: CLAUDE.md:1: names the skill `house-style`, missing from `.claude/skills` and `.agents/skills`; render it with the template or drop the sentence",
                "agent-docs: CLAUDE.md:1: names the skill `baukit-plan`, missing from `.claude/skills` and `.agents/skills`; render it with the template or drop the sentence",
            ]
        );
        for skill in ["house-style", "baukit-plan"] {
            add_skill(root.path(), ".claude/skills", skill)?;
        }
        add_skill(root.path(), ".agents/skills", "baukit-plan")?;
        assert_eq!(
            messages(root.path(), claude)?,
            [
                "agent-docs: CLAUDE.md:1: names the skill `house-style`, missing from `.agents/skills`; render it with the template or drop the sentence"
            ]
        );
        Ok(())
    }

    #[test]
    fn baukit_keeps_its_skills_in_the_source_directory() -> Result<()> {
        let root = tempfile::tempdir()?;
        add_skill(root.path(), SKILL_SOURCE, "baukit-plan")?;
        assert!(messages(root.path(), "Run `baukit-plan`.\n")?.is_empty());
        Ok(())
    }

    #[test]
    fn links_out_of_the_repository_fail() -> Result<()> {
        let root = tempfile::tempdir()?;
        assert_eq!(
            messages(
                root.path(),
                "[in](docs/a.md) [web](https://example.com)\n[out](../other/README.md) [home](~/notes.md)\n"
            )?,
            [
                "agent-docs: CLAUDE.md:2: the link to `../other/README.md` leaves the repository; another checkout does not have that file",
                "agent-docs: CLAUDE.md:2: the link to `~/notes.md` leaves the repository; another checkout does not have that file",
            ]
        );
        Ok(())
    }

    #[test]
    fn skills_linked_to_another_checkout_fail() -> Result<()> {
        let root = tempfile::tempdir()?;
        let skills = root.path().join(".claude/skills");
        fs::create_dir_all(&skills)?;
        add_skill(root.path(), ".agents/skills", "inside")?;
        symlink("../../.agents/skills/inside", skills.join("inside"))?;
        symlink("../../../baukit/agent-skills/skills/qa", skills.join("qa"))?;
        symlink("/srv/baukit/agent-skills/skills/x", skills.join("x"))?;
        symlink("/srv/data", root.path().join("data"))?;
        assert_eq!(
            messages(root.path(), "")?,
            [
                "agent-docs: .claude/skills/qa: links to `../../../baukit/agent-skills/skills/qa` outside the repository; commit a copy instead, which `agent-skills/install.sh --copy` writes for a baukit skill",
                "agent-docs: .claude/skills/x: links to `/srv/baukit/agent-skills/skills/x` outside the repository; commit a copy instead, which `agent-skills/install.sh --copy` writes for a baukit skill",
            ]
        );
        Ok(())
    }
}
