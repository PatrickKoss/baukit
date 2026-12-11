use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};
use baukit_cli::{
    architecture::{ARCHITECTURE_PATH, DiskFiles, render},
    generate_new,
};

#[path = "support/snapshot_flavors.rs"]
mod snapshot_flavors;

use snapshot_flavors::snapshot_flavors;

const FINDINGS_EXIT: i32 = 1;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/architecture")
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            fs::create_dir_all(&target)?;
            copy_tree(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

fn baukit(root: &Path, args: &[&str]) -> Result<(i32, String)> {
    let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(args)
        .arg("--root")
        .arg(root)
        .output()?;
    let code = output.status.code().context("baukit was killed")?;
    Ok((
        code,
        format!(
            "{}{}",
            String::from_utf8(output.stdout)?,
            String::from_utf8(output.stderr)?
        ),
    ))
}

#[test]
fn the_fixture_product_renders_the_reviewed_document() -> Result<()> {
    let product = fixture().join("product");
    let rendered = render(&DiskFiles::new(&product))?;
    let expected = fs::read_to_string(fixture().join("expected.md"))?;
    assert_eq!(rendered, expected);
    Ok(())
}

#[test]
fn rendering_twice_gives_the_same_bytes() -> Result<()> {
    let product = fixture().join("product");
    let first = render(&DiskFiles::new(&product))?;
    let copy = tempfile::tempdir()?;
    copy_tree(&product, copy.path())?;
    let second = render(&DiskFiles::new(copy.path()))?;
    assert_eq!(first, second);
    ensure!(
        !first.contains(&product.to_string_lossy().into_owned()),
        "the document holds an absolute path"
    );
    Ok(())
}

#[test]
fn missing_optional_inputs_render_as_stated_gaps() -> Result<()> {
    let root = tempfile::tempdir()?;
    let manifest = fs::read_to_string(fixture().join("product/baukit.toml"))?;
    let without_operator = manifest
        .split("[architecture.operator]")
        .next()
        .context("fixture manifest")?;
    fs::write(root.path().join("baukit.toml"), without_operator)?;
    let rendered = render(&DiskFiles::new(root.path()))?;
    for gap in [
        "- operator: TODO.",
        "- data-inventory.toml is missing",
        "- deploy/values.yaml is missing",
        "- backend/openapi.json is missing",
        "- Clerk (identity provider) has no `[egress.*]` entry",
        "operator[\"operator: TODO\"]",
    ] {
        ensure!(rendered.contains(gap), "missing `{gap}` in:\n{rendered}");
    }
    Ok(())
}

#[test]
fn check_fails_on_a_missing_or_stale_file_and_names_the_command() -> Result<()> {
    let root = tempfile::tempdir()?;
    copy_tree(&fixture().join("product"), root.path())?;

    let (code, output) = baukit(root.path(), &["check", "architecture"])?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    ensure!(
        output.contains("docs/architecture.md is missing; run `baukit architecture`"),
        "{output}"
    );

    let (code, output) = baukit(root.path(), &["architecture"])?;
    ensure!(code == 0, "{output}");
    let (code, output) = baukit(root.path(), &["check", "architecture"])?;
    ensure!(code == 0, "{output}");
    let (code, output) = baukit(root.path(), &["architecture", "--check"])?;
    ensure!(code == 0, "{output}");

    let values = root.path().join("deploy/values.yaml");
    let changed = fs::read_to_string(&values)?.replace("mcp.shop.example", "mcp2.shop.example");
    fs::write(&values, changed)?;
    let (code, output) = baukit(root.path(), &["check", "architecture"])?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    ensure!(
        output
            .contains("differs from what the product's files describe; run `baukit architecture`"),
        "{output}"
    );
    let (code, output) = baukit(root.path(), &["architecture", "--check"])?;
    ensure!(code == FINDINGS_EXIT, "{output}");
    Ok(())
}

#[test]
fn check_skips_a_tree_without_a_manifest() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (code, output) = baukit(root.path(), &["check", "architecture"])?;
    ensure!(code == 0, "{output}");
    assert_eq!(output, "architecture: ok\n");
    Ok(())
}

fn mermaid_blocks(document: &str) -> Vec<Vec<&str>> {
    let mut blocks = Vec::new();
    let mut current: Option<Vec<&str>> = None;
    for line in document.lines() {
        match (&mut current, line) {
            (None, "```mermaid") => current = Some(Vec::new()),
            (Some(_), "```") => blocks.extend(current.take()),
            (Some(block), line) => block.push(line.trim()),
            (None, _) => {}
        }
    }
    blocks
}

fn safe_id(id: &str) -> bool {
    id.starts_with(|c: char| c.is_ascii_lowercase())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

const ENTITIES: [&str; 5] = ["#quot;", "#lt;", "#gt;", "#35;", "#124;"];

/// A label is one `"..."` string. Inside it only `<br/>` and Mermaid entity codes may stand for
/// a quote, bracket, pipe, angle bracket or hash.
fn quoted_label(label: &str) -> bool {
    let Some(text) = label
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    else {
        return false;
    };
    let mut text = text.replace("<br/>", "");
    for entity in ENTITIES {
        text = text.replace(entity, "");
    }
    !text
        .chars()
        .any(|c| matches!(c, '"' | '[' | ']' | '|' | '<' | '>' | '#' | '\n'))
}

fn mermaid_line_problem(line: &str) -> Option<String> {
    if line == "flowchart LR" || line == "end" {
        return None;
    }
    if let Some(rest) = line.strip_prefix("subgraph ") {
        let well_formed = rest.split_once('[').is_some_and(|(id, label)| {
            safe_id(id) && label.strip_suffix(']').is_some_and(quoted_label)
        });
        return (!well_formed).then(|| format!("bad subgraph `{line}`"));
    }
    if let Some((from, rest)) = line.split_once(" -->|") {
        let Some((label, to)) = rest.rsplit_once("| ") else {
            return Some(format!("bad edge `{line}`"));
        };
        return (!safe_id(from) || !safe_id(to) || !quoted_label(label))
            .then(|| format!("bad edge `{line}`"));
    }
    let well_formed = line.split_once('[').is_some_and(|(id, label)| {
        safe_id(id) && label.strip_suffix(']').is_some_and(quoted_label)
    });
    (!well_formed).then(|| format!("bad node `{line}`"))
}

fn mermaid_problems(document: &str) -> Vec<String> {
    let blocks = mermaid_blocks(document);
    let mut problems = Vec::new();
    if blocks.is_empty() {
        problems.push("no mermaid block".to_owned());
    }
    for block in blocks {
        if block.first() != Some(&"flowchart LR") {
            problems.push("a block does not start with `flowchart LR`".to_owned());
        }
        let mut depth = 0_i32;
        for line in &block {
            if line.starts_with("subgraph ") {
                depth += 1;
            } else if *line == "end" {
                depth -= 1;
            }
            if depth < 0 {
                problems.push("`end` without `subgraph`".to_owned());
            }
            problems.extend(mermaid_line_problem(line));
        }
        if depth != 0 {
            problems.push("unbalanced subgraphs".to_owned());
        }
    }
    problems
}

#[test]
fn the_structure_check_rejects_broken_mermaid() {
    for broken in [
        "```mermaid\nflowchart LR\n  subgraph z_a[\"A\"]\n```\n",
        "```mermaid\nflowchart LR\n  end\n```\n",
        "```mermaid\nflowchart LR\n  Bad-Id[\"A\"]\n```\n",
        "```mermaid\nflowchart LR\n  a[A]\n```\n",
        "```mermaid\nflowchart LR\n  a[\"say \"hi\"\"]\n```\n",
        "```mermaid\nflowchart LR\n  a -->|\"x|y\"| b\n```\n",
    ] {
        assert!(!mermaid_problems(broken).is_empty(), "accepted:\n{broken}");
    }
    let escaped =
        "```mermaid\nflowchart LR\n  a[\"say #quot;hi#quot; #lt;b#gt;<br/>x #35;1\"]\n```\n";
    assert_eq!(mermaid_problems(escaped), Vec::<String>::new());
}

#[test]
fn every_flavor_renders_well_formed_mermaid_that_its_check_accepts() -> Result<()> {
    let parent = tempfile::tempdir()?;
    for (flavor, options) in snapshot_flavors(parent.path()) {
        let mut options = options;
        options.directory = parent.path().join(flavor);
        let root = generate_new(&options)?;
        let document = fs::read_to_string(root.join(ARCHITECTURE_PATH))?;
        let problems = mermaid_problems(&document);
        ensure!(problems.is_empty(), "{flavor}: {problems:?}\n{document}");
        assert_eq!(document, render(&DiskFiles::new(&root))?, "{flavor}");
        let (code, output) = baukit(&root, &["check", "architecture"])?;
        ensure!(code == 0, "{flavor}: {output}");
        let threat_model = fs::read_to_string(root.join("docs/threat-model.md"))?;
        assert_eq!(
            threat_model_zones(&threat_model),
            container_zones(&document),
            "{flavor}: the threat model's trust zones differ from the container view"
        );
    }
    Ok(())
}

fn container_zones(document: &str) -> Vec<String> {
    let Some(start) = document.find("## Container view") else {
        return Vec::new();
    };
    document[start..]
        .lines()
        .take_while(|line| *line != "```")
        .filter_map(|line| line.trim().strip_prefix("subgraph "))
        .filter_map(|rest| rest.split_once("[\"").map(|(_, title)| title))
        .filter_map(|title| title.strip_suffix("\"]"))
        .map(str::to_owned)
        .collect()
}

fn threat_model_zones(text: &str) -> Vec<String> {
    text.lines()
        .skip_while(|line| *line != "## Trust zones")
        .skip(1)
        .take_while(|line| !line.starts_with("## "))
        .filter_map(|line| line.strip_prefix("| "))
        .filter_map(|row| row.split_once(" |").map(|(zone, _)| zone))
        .filter(|zone| *zone != "Zone")
        .map(str::to_owned)
        .collect()
}
