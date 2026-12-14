use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use baukit_cli::{
    AuthProvider, Component, Components, NewOptions, QualityProfile, SKILL_ROOTS,
    UNRENDERED_SKILL_DIRS, check::rule_names, cli::command, generate_new, rendered_skills,
};

const SKILL_FILE: &str = "SKILL.md";
const ARGUMENTS_HEADING: &str = "## Arguments";
const ARGUMENT_COLUMNS: usize = 3;
const CLAP_FLAGS: &[&str] = &["help", "version"];
const COMMAND_STOPS: &[&str] = &["&&", "||", "|", ";", ">", "2>&1"];

fn skills_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../agent-skills/skills")
}

fn skill_dirs() -> Result<Vec<PathBuf>> {
    let mut dirs = Vec::new();
    for entry in fs::read_dir(skills_root())? {
        let path = entry?.path();
        if path.join(SKILL_FILE).is_file() {
            dirs.push(path);
        }
    }
    dirs.sort();
    Ok(dirs)
}

fn files_under(root: &Path) -> Result<BTreeSet<PathBuf>> {
    let mut files = BTreeSet::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(&directory)? {
            let path = entry?.path();
            if path.is_dir() {
                pending.push(path);
            } else {
                files.insert(path.strip_prefix(root)?.to_path_buf());
            }
        }
    }
    Ok(files)
}

fn product_options(directory: &Path, components: Components) -> NewOptions {
    NewOptions {
        name: "skills-app".to_owned(),
        directory: directory.to_path_buf(),
        components,
        auth: None,
        force: false,
        into_existing: false,
        resolve_lockfiles: false,
        baukit_path: Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../rust")),
        port_offset: 0,
        quality: QualityProfile::Standard,
        issued_on: None,
    }
}

fn is_unrendered(file: &Path) -> bool {
    file.components()
        .next()
        .and_then(|first| first.as_os_str().to_str())
        .is_some_and(|first| UNRENDERED_SKILL_DIRS.contains(&first))
}

#[test]
fn a_product_receives_the_skills_of_its_capabilities_in_both_roots() -> Result<()> {
    let client = [
        "baukit-accessibility",
        "baukit-localization",
        "baukit-mirrored-domain-logic",
        "qa",
    ];
    for (components, absent) in [
        (
            Components::from([Component::Backend]),
            [client.as_slice(), &["baukit-offline-sync"]].concat(),
        ),
        (
            Components::from([Component::Web]),
            vec!["baukit-offline-sync"],
        ),
        (Components::from([Component::Mobile]), Vec::new()),
    ] {
        let parent = tempfile::tempdir()?;
        let product = generate_new(&product_options(parent.path(), components))?;
        let expected: BTreeSet<PathBuf> = skill_dirs()?
            .iter()
            .filter_map(|dir| dir.file_name())
            .filter(|name| *name != "baukit-new-product")
            .filter(|name| !absent.iter().any(|skipped| name == skipped))
            .map(PathBuf::from)
            .chain(
                components
                    .contains(Component::Backend)
                    .then(|| PathBuf::from("baukit-backend")),
            )
            .collect();
        for root in SKILL_ROOTS {
            let rendered: BTreeSet<PathBuf> = fs::read_dir(product.join(root))?
                .map(|entry| Ok(PathBuf::from(entry?.file_name())))
                .collect::<Result<_>>()?;
            assert_eq!(rendered, expected, "{root} with {components:?}");
            let broken = broken_links(&product.join(root))?;
            assert!(broken.is_empty(), "{root} with {components:?}: {broken:?}");
        }
        let manifest = fs::read_to_string(product.join(".baukit/template-files.toml"))?;
        for skill in &expected {
            for root in SKILL_ROOTS {
                let path = format!("{root}/{}/{SKILL_FILE}", skill.display());
                assert!(manifest.contains(&path), "{path} is not template-owned");
            }
        }
        let check = std::process::Command::new(env!("CARGO_BIN_EXE_baukit"))
            .args(["check", "agent-docs", "docs", "--root"])
            .arg(&product)
            .output()?;
        assert!(check.status.success(), "{components:?}: {check:?}");
    }
    Ok(())
}

fn broken_links(root: &Path) -> Result<Vec<String>> {
    let canonical = root.canonicalize()?;
    let mut broken = Vec::new();
    for file in files_under(root)? {
        if file.extension().is_none_or(|extension| extension != "md") {
            continue;
        }
        let path = root.join(&file);
        let directory = path.parent().unwrap_or(root);
        for target in relative_links(&fs::read_to_string(&path)?) {
            let inside = directory
                .join(&target)
                .canonicalize()
                .is_ok_and(|resolved| resolved.starts_with(&canonical));
            if !inside {
                broken.push(format!("{}: {target}", file.display()));
            }
        }
    }
    Ok(broken)
}

#[test]
fn every_rendered_skill_matches_its_source_byte_for_byte() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let components = Components::from([Component::Mobile]);
    let product = generate_new(&product_options(parent.path(), components))?;
    let mut differences = Vec::new();
    for skill in rendered_skills(components) {
        let source = skills_root().join(skill);
        let source_files: BTreeSet<PathBuf> = files_under(&source)?
            .into_iter()
            .filter(|file| !is_unrendered(file))
            .collect();
        for root in SKILL_ROOTS {
            let rendered = product.join(root).join(skill);
            let rendered_files = files_under(&rendered)
                .with_context(|| format!("{} is missing", rendered.display()))?;
            if rendered_files != source_files {
                differences.push(format!("{root}/{skill}: file list differs"));
            }
            for file in &source_files {
                if fs::read(source.join(file))? != fs::read(rendered.join(file)).unwrap_or_default()
                {
                    differences.push(format!("{root}/{skill}/{}", file.display()));
                }
            }
        }
    }
    assert!(
        differences.is_empty(),
        "rendered skills differ: {differences:?}"
    );
    Ok(())
}

#[test]
fn every_skill_has_a_sound_structure() -> Result<()> {
    let mut findings = Vec::new();
    for dir in skill_dirs()? {
        findings.extend(skill_findings(&dir)?);
    }
    assert!(
        findings.is_empty(),
        "skill findings:\n{}",
        findings.join("\n")
    );
    Ok(())
}

fn skill_findings(dir: &Path) -> Result<Vec<String>> {
    let name = dir
        .file_name()
        .and_then(|name| name.to_str())
        .context("skill directory name is not UTF-8")?;
    let skill = fs::read_to_string(dir.join(SKILL_FILE))?;
    let mut findings = Vec::new();
    match front_matter_value(&skill, "name") {
        Some(value) if value == name => {}
        other => findings.push(format!("{name}: front matter name is {other:?}")),
    }
    if !front_matter_value(&skill, "description").is_some_and(|text| text.contains("Use when")) {
        findings.push(format!("{name}: description lacks \"Use when\""));
    }
    if let Err(error) = check_argument_table(&skill) {
        findings.push(format!("{name}: argument table: {error}"));
    }
    for file in files_under(dir)? {
        let Some("md") = file.extension().and_then(|extension| extension.to_str()) else {
            continue;
        };
        let text = fs::read_to_string(dir.join(&file))?;
        let label = format!("{name}/{}", file.display());
        for target in relative_links(&text) {
            let base = dir.join(&file);
            let resolved = base.parent().unwrap_or(dir).join(&target);
            if !resolved.exists() {
                findings.push(format!("{label}: link target {target} does not exist"));
            }
        }
        findings.extend(
            command_findings(&text)
                .into_iter()
                .map(|finding| format!("{label}: {finding}")),
        );
    }
    Ok(findings)
}

fn front_matter_value(skill: &str, key: &str) -> Option<String> {
    let body = skill.strip_prefix("---\n")?;
    let end = body.find("\n---")?;
    body[..end].lines().find_map(|line| {
        line.strip_prefix(key)
            .and_then(|rest| rest.strip_prefix(':'))
            .map(|value| value.trim().to_owned())
    })
}

fn check_argument_table(skill: &str) -> Result<()> {
    let Some(start) = skill.find(ARGUMENTS_HEADING) else {
        return Ok(());
    };
    let section = &skill[start + ARGUMENTS_HEADING.len()..];
    let section = section.split("\n## ").next().unwrap_or_default();
    if !section.contains("$ARGUMENTS") {
        bail!("the section does not name $ARGUMENTS");
    }
    let rows: Vec<&str> = section
        .lines()
        .filter(|line| line.trim_start().starts_with('|'))
        .collect();
    let [header, separator, body @ ..] = rows.as_slice() else {
        bail!("no table with a header and a separator");
    };
    if table_cells(header) != ["Argument", "Default", "Meaning"] {
        bail!("header is {header}");
    }
    if !table_cells(separator)
        .iter()
        .all(|cell| !cell.is_empty() && cell.chars().all(|c| c == '-' || c == ':'))
    {
        bail!("separator is {separator}");
    }
    if body.is_empty() {
        bail!("no argument rows");
    }
    for row in body {
        let cells = table_cells(row);
        if cells.len() != ARGUMENT_COLUMNS || cells[0].is_empty() || cells[2].is_empty() {
            bail!("row {row} does not have an argument, a default and a meaning");
        }
    }
    Ok(())
}

fn table_cells(row: &str) -> Vec<String> {
    let trimmed = row.trim().trim_start_matches('|').trim_end_matches('|');
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut in_code = false;
    for character in trimmed.chars() {
        match character {
            '`' => {
                in_code = !in_code;
                current.push(character);
            }
            '|' if !in_code => cells.push(std::mem::take(&mut current).trim().to_owned()),
            _ => current.push(character),
        }
    }
    cells.push(current.trim().to_owned());
    cells
}

fn relative_links(text: &str) -> Vec<String> {
    let mut targets = Vec::new();
    let mut rest = text;
    while let Some(index) = rest.find("](") {
        rest = &rest[index + 2..];
        let Some(end) = rest.find(')') else { break };
        let target = rest[..end].split('#').next().unwrap_or_default();
        if !target.is_empty() && !target.contains("://") && !target.starts_with("mailto:") {
            targets.push(target.to_owned());
        }
    }
    targets
}

fn code_snippets(text: &str) -> Vec<String> {
    let mut snippets = Vec::new();
    let mut in_fence = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            snippets.push(line.to_owned());
            continue;
        }
        snippets.extend(line.split('`').skip(1).step_by(2).map(str::to_owned));
    }
    snippets
}

fn command_findings(text: &str) -> Vec<String> {
    let rules = rule_names();
    let mut findings = Vec::new();
    for snippet in code_snippets(text) {
        let tokens: Vec<&str> = snippet.split_whitespace().collect();
        for (index, token) in tokens.iter().enumerate() {
            let invoked =
                *token == "baukit" || (token.ends_with("/baukit") && !token.contains("://"));
            if !invoked {
                continue;
            }
            let arguments = tokens[index + 1..]
                .iter()
                .copied()
                .take_while(|token| !COMMAND_STOPS.contains(token))
                .collect::<Vec<_>>();
            if let Err(error) = check_invocation(&arguments, &rules) {
                findings.push(format!("`{}`: {error}", snippet.trim()));
            }
        }
    }
    findings
}

fn check_invocation(arguments: &[&str], rules: &[&str]) -> Result<()> {
    let root = command();
    let mut path = vec![root];
    let mut positional_seen = false;
    for argument in arguments {
        let current = path.last().context("empty command path")?;
        if let Some(flag) = argument.strip_prefix("--") {
            let flag = flag.split('=').next().unwrap_or_default();
            if flag.is_empty() || !flag.chars().all(|c| c.is_ascii_lowercase() || c == '-') {
                continue;
            }
            let known = CLAP_FLAGS.contains(&flag)
                || path.iter().any(|command| {
                    command
                        .get_arguments()
                        .any(|candidate| candidate.get_long() == Some(flag))
                });
            if !known {
                bail!("`--{flag}` is not a flag of `{}`", current.get_name());
            }
            continue;
        }
        if positional_seen || !is_word(argument) {
            positional_seen = true;
            continue;
        }
        if let Some(subcommand) = current.find_subcommand(argument) {
            let subcommand = subcommand.clone();
            path.push(subcommand);
            continue;
        }
        if current.has_subcommands() && path.len() == 1 {
            bail!("`{argument}` is not a baukit subcommand");
        }
        if current.get_name() == "check" && !rules.contains(argument) {
            bail!("`{argument}` is not a `baukit check` rule");
        }
        positional_seen = true;
    }
    Ok(())
}

fn is_word(token: &str) -> bool {
    !token.is_empty() && token.chars().all(|c| c.is_ascii_lowercase() || c == '-')
}

#[test]
fn a_strict_product_with_every_capability_passes_the_docs_checks() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let components = Components::from([
        Component::Backend,
        Component::Worker,
        Component::Mobile,
        Component::Web,
        Component::Mcp,
        Component::Platform,
    ]);
    let product = generate_new(&NewOptions {
        auth: Some(AuthProvider::Oidc),
        quality: QualityProfile::Strict,
        ..product_options(parent.path(), components)
    })?;
    let check = std::process::Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(["check", "agent-docs", "docs", "--root"])
        .arg(&product)
        .output()?;
    assert!(check.status.success(), "{check:?}");
    Ok(())
}
