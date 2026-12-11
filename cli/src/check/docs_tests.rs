use std::fs;

use anyhow::Result;

use super::*;
use crate::check::{CheckConfig, CheckOptions};

const ADR: &str = "# ADR 0001: Keep it small\n\n## Status\n\nAccepted, 2026-12-07.\n\n## Decision\n\nSmall.\n\n## Enforced by\n\nA test.\n\n## History\n\nNone.\n";
const THREAT_ROW: &str = "| Items | content | TODO(owner) |\n";

struct Product {
    root: tempfile::TempDir,
}

impl Product {
    fn new() -> Result<Self> {
        let product = Self {
            root: tempfile::tempdir()?,
        };
        product.write(MANIFEST, "schema_version = 1\n")?;
        product.write(DOCS_INDEX, "# Docs\n\n- [Threat model](threat-model.md)\n")?;
        product.write(THREAT_MODEL, "# Threat model\n")?;
        Ok(product)
    }

    fn write(&self, relative: &str, text: &str) -> Result<()> {
        let path = self.root.path().join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, text)?;
        Ok(())
    }

    fn findings(&self) -> Result<Vec<String>> {
        self.findings_with(&CheckConfig::default())
    }

    fn findings_with(&self, config: &CheckConfig) -> Result<Vec<String>> {
        let context = CheckContext {
            root: self.root.path(),
            config,
            options: CheckOptions::default(),
        };
        Ok(Docs
            .run(&context)?
            .iter()
            .map(ToString::to_string)
            .collect())
    }
}

fn waivers(source: &str) -> Result<CheckConfig> {
    Ok(toml::from_str(source)?)
}

#[test]
fn an_indexed_product_passes() -> Result<()> {
    let product = Product::new()?;
    product.write(
        DOCS_INDEX,
        "# Docs\n\n- [Threat model](./threat-model.md#trust)\n- [ADRs](adr/)\n- [Runbooks](runbooks/)\n",
    )?;
    product.write(ADR_INDEX, "| 0001 | [Small](0001-small.md) | Accepted |\n")?;
    product.write("docs/adr/0001-small.md", ADR)?;
    product.write("docs/runbooks/api-down.md", "# ApiDown\n")?;
    product.write("docs/plans/next.md", "- [ ] open\n- [x] done\n")?;
    product.write("README.md", "# Product\n")?;
    assert_eq!(product.findings()?, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_repository_without_a_manifest_gets_a_note() -> Result<()> {
    let product = Product::new()?;
    fs::remove_file(product.root.path().join(MANIFEST))?;
    product.write("docs/orphan.md", "# Orphan\n")?;
    assert_eq!(
        product.findings()?,
        ["docs: baukit.toml: note: missing; the docs rule checks generated products only"]
    );
    Ok(())
}

#[test]
fn an_unlinked_doc_fails() -> Result<()> {
    let product = Product::new()?;
    product.write("docs/orphan.md", "# Orphan\n")?;
    product.write("docs/guide/README.md", "- [Linked](linked.md)\n")?;
    product.write("docs/guide/linked.md", "# Linked\n")?;
    assert_eq!(
        product.findings()?,
        [
            "docs: docs/guide/README.md: unindexed: no link from docs/README.md or an index page it links to",
            "docs: docs/guide/linked.md: unindexed: no link from docs/README.md or an index page it links to",
            "docs: docs/orphan.md: unindexed: no link from docs/README.md or an index page it links to",
        ]
    );
    product.write(
        DOCS_INDEX,
        "- [Threat](threat-model.md)\n- [Orphan](orphan.md)\n- [Guide](guide/)\n",
    )?;
    assert_eq!(product.findings()?, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_missing_index_fails() -> Result<()> {
    let product = Product::new()?;
    fs::remove_file(product.root.path().join(DOCS_INDEX))?;
    assert_eq!(
        product.findings()?,
        [
            "docs: docs/README.md: unindexed: missing; link every doc under docs/ from it, grouped by reader"
        ]
    );
    Ok(())
}

#[test]
fn an_adr_outside_the_format_fails() -> Result<()> {
    let product = Product::new()?;
    product.write(
        DOCS_INDEX,
        "- [Threat](threat-model.md)\n- [ADRs](adr/README.md)\n",
    )?;
    product.write(ADR_INDEX, "# ADRs\n")?;
    product.write(
        "docs/adr/0002-loose.md",
        "# ADR 0002: Loose\n\n## Status\n\naccepted\n\n## Decision\n\nLoose.\n",
    )?;
    assert_eq!(
        product.findings()?,
        [
            "docs: docs/adr/0002-loose.md: unindexed: no link from docs/README.md or an index page it links to",
            "docs: docs/adr/0002-loose.md: adr: missing from docs/adr/README.md",
            "docs: docs/adr/0002-loose.md: adr: the `## Status` line must start with Proposed, Accepted, Amended YYYY-MM-DD, Superseded by NNNN or Deferred",
            "docs: docs/adr/0002-loose.md: adr: no `## Enforced by` section",
            "docs: docs/adr/0002-loose.md: adr: no `## History` section",
        ]
    );
    Ok(())
}

#[test]
fn adrs_without_an_adr_index_fail() -> Result<()> {
    let product = Product::new()?;
    product.write(
        DOCS_INDEX,
        "- [Threat](threat-model.md)\n- [ADR](adr/0001-small.md)\n",
    )?;
    product.write("docs/adr/0001-small.md", ADR)?;
    assert_eq!(
        product.findings()?,
        [
            "docs: docs/adr/README.md: adr: missing; list every ADR with its status and keep the format there"
        ]
    );
    Ok(())
}

#[test]
fn a_missing_adr_index_still_reports_each_adr_in_the_same_run() -> Result<()> {
    let product = Product::new()?;
    product.write(
        DOCS_INDEX,
        "- [Threat](threat-model.md)\n- [ADR](adr/0002-loose.md)\n",
    )?;
    product.write(
        "docs/adr/0002-loose.md",
        "# ADR 0002: Loose\n\n## Status\n\naccepted\n\n## Decision\n\nLoose.\n",
    )?;
    assert_eq!(
        product.findings()?,
        [
            "docs: docs/adr/README.md: adr: missing; list every ADR with its status and keep the format there",
            "docs: docs/adr/0002-loose.md: adr: the `## Status` line must start with Proposed, Accepted, Amended YYYY-MM-DD, Superseded by NNNN or Deferred",
            "docs: docs/adr/0002-loose.md: adr: no `## Enforced by` section",
            "docs: docs/adr/0002-loose.md: adr: no `## History` section",
        ]
    );
    Ok(())
}

#[test]
fn status_vocabulary_accepts_dates_and_successors_only() {
    for status in [
        "Accepted",
        "Accepted, 2026-12-07.",
        "Proposed",
        "Deferred until a second consumer.",
        "Amended 2026-11-27",
        "Superseded by 0031",
    ] {
        assert!(is_known_status(status), "{status}");
    }
    for status in [
        "",
        "accepted",
        "Acceptedly",
        "Amended",
        "Amended 2026-1-27",
        "Superseded by 31",
        "Done",
    ] {
        assert!(!is_known_status(status), "{status}");
    }
}

#[test]
fn a_finished_plan_fails() -> Result<()> {
    let product = Product::new()?;
    product.write(
        "docs/plans/done.md",
        "# Done\n\n- [x] shipped\n  * [-] dropped\n",
    )?;
    product.write("docs/plans/empty.md", "# Notes without items\n")?;
    product.write("docs/plans/README.md", "- [x] not a plan\n")?;
    assert_eq!(
        product.findings()?,
        [
            "docs: docs/plans/done.md: plan: every item is done `[x]` or dropped `[-]`; file what is left as issues, record decisions as ADRs, then delete the plan"
        ]
    );
    Ok(())
}

#[test]
fn a_plan_outside_the_plans_directory_fails() -> Result<()> {
    let product = Product::new()?;
    product.write("ADOPTION_PLAN.md", "- [ ] open\n")?;
    product.write("docs/v2-plan.md", "- [ ] open\n")?;
    product.write("docs/platform.md", "# Not a plan\n")?;
    product.write(
        "docs/weekly-plan.md",
        "# Weekly plan\n\nThe worker writes a plan every Sunday.\n",
    )?;
    product.write(
        DOCS_INDEX,
        "- [Threat](threat-model.md)\n- [v2](v2-plan.md)\n- [Platform](platform.md)\n- [Weekly](weekly-plan.md)\n",
    )?;
    assert_eq!(
        product.findings()?,
        [
            "docs: ADOPTION_PLAN.md: plan: a plan lives in docs/plans/<slug>.md while it is open; move it there or delete it",
            "docs: docs/v2-plan.md: plan: a plan lives in docs/plans/<slug>.md while it is open; move it there or delete it",
        ]
    );
    Ok(())
}

#[test]
fn tracker_names_fail() -> Result<()> {
    let product = Product::new()?;
    for name in [
        "baukit-0.30-upgrade.md",
        "docs/baukit-0.10.2-adoption.md",
        "QA_UX_AUDIT.md",
    ] {
        product.write(name, "# Tracker\n")?;
    }
    product.write("docs/audit-log.md", "# The audit log feature\n")?;
    product.write(
        DOCS_INDEX,
        "- [Threat](threat-model.md)\n- [A](baukit-0.10.2-adoption.md)\n- [Log](audit-log.md)\n",
    )?;
    let message = "upgrade, adoption and audit trackers are not kept; file open items as issues, check findings against the code, then delete the file";
    assert_eq!(
        product.findings()?,
        [
            format!("docs: QA_UX_AUDIT.md: tracker: {message}"),
            format!("docs: baukit-0.30-upgrade.md: tracker: {message}"),
            format!("docs: docs/baukit-0.10.2-adoption.md: tracker: {message}"),
        ]
    );
    Ok(())
}

#[test]
fn a_home_path_fails() -> Result<()> {
    let product = Product::new()?;
    product.write(
        "README.md",
        "# Product\n\nRun /home/dev/product/scripts/x.sh\n",
    )?;
    assert_eq!(
        product.findings()?,
        [
            "docs: README.md:3: home-path: names a home directory path; use a path relative to the repository"
        ]
    );
    Ok(())
}

#[test]
fn a_macos_home_path_fails() -> Result<()> {
    let product = Product::new()?;
    product.write(
        "README.md",
        "# Product\n\nOpen /Users/dev/product/notes.md\n",
    )?;
    assert_eq!(
        product.findings()?,
        [
            "docs: README.md:3: home-path: names a home directory path; use a path relative to the repository"
        ]
    );
    Ok(())
}

#[test]
fn a_home_segment_inside_a_url_passes() -> Result<()> {
    let product = Product::new()?;
    product.write(
        "README.md",
        "# Product\n\nSee https://example.com/en/home/main-navigation/page\n",
    )?;
    assert_eq!(product.findings()?, Vec::<String>::new());
    Ok(())
}

#[test]
fn container_home_directories_pass() -> Result<()> {
    let product = Product::new()?;
    product.write(
        "README.md",
        "# Product\n\nMount ./stubs:/home/wiremock:ro\n\nThe pod sets HOME (`/home/emu`).\n",
    )?;
    assert_eq!(product.findings()?, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_home_segment_inside_a_relative_path_passes() -> Result<()> {
    let product = Product::new()?;
    product.write("README.md", "# Product\n\nEdit app/home/screen/index.tsx\n")?;
    assert_eq!(product.findings()?, Vec::<String>::new());
    Ok(())
}

#[test]
fn owner_todos_fail_only_once_the_product_is_live() -> Result<()> {
    let product = Product::new()?;
    product.write(
        THREAT_MODEL,
        &format!("# Threat model\n\nReplace every `TODO(owner)` before release.\n\n{THREAT_ROW}"),
    )?;
    assert_eq!(product.findings()?, Vec::<String>::new());
    product.write(MANIFEST, "schema_version = 1\n\n[release]\nlive = true\n")?;
    assert_eq!(
        product.findings()?,
        [
            "docs: docs/threat-model.md:5: threat-model-todo: `[release] live = true` in baukit.toml, so every `TODO(owner)` needs an owner and a control; use the baukit-threat-model skill"
        ]
    );
    Ok(())
}

#[test]
fn an_unknown_release_key_is_an_error() -> Result<()> {
    let product = Product::new()?;
    product.write(MANIFEST, "[release]\nlive = true\nsoon = true\n")?;
    assert!(product.findings().is_err());
    Ok(())
}

#[test]
fn a_waiver_with_a_reason_hides_its_finding() -> Result<()> {
    let product = Product::new()?;
    product.write("docs/orphan.md", "# Orphan\n")?;
    let config = waivers(
        "[[docs.waivers]]\npath = \"docs/orphan.md\"\nkind = \"unindexed\"\nreason = \"read by the release script, not by people\"\n",
    )?;
    assert_eq!(product.findings_with(&config)?, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_waiver_without_a_reason_fails_and_waives_nothing() -> Result<()> {
    let product = Product::new()?;
    product.write("docs/orphan.md", "# Orphan\n")?;
    let config = waivers(
        "[[docs.waivers]]\npath = \"docs/orphan.md\"\nkind = \"unindexed\"\nreason = \" \"\n",
    )?;
    assert_eq!(
        product.findings_with(&config)?,
        [
            "docs: baukit-check.toml: the docs waiver for `docs/orphan.md` (unindexed) has no reason; say why the finding is acceptable",
            "docs: docs/orphan.md: unindexed: no link from docs/README.md or an index page it links to",
        ]
    );
    let missing = waivers("[[docs.waivers]]\npath = \"docs/orphan.md\"\nkind = \"unindexed\"\n")?;
    assert_eq!(product.findings_with(&missing)?.len(), 2);
    Ok(())
}

#[test]
fn a_stale_waiver_fails() -> Result<()> {
    let product = Product::new()?;
    let config = waivers(
        "[[docs.waivers]]\npath = \"docs/gone.md\"\nkind = \"tracker\"\nreason = \"kept for the auditor\"\n",
    )?;
    assert_eq!(
        product.findings_with(&config)?,
        [
            "docs: baukit-check.toml: the docs waiver for `docs/gone.md` (tracker) matches no finding; remove it"
        ]
    );
    Ok(())
}

#[test]
fn an_unknown_waiver_kind_is_a_config_error() {
    assert!(
        waivers("[[docs.waivers]]\npath = \"x\"\nkind = \"anything\"\nreason = \"r\"\n").is_err()
    );
}

#[test]
fn links_resolve_relative_to_the_page_and_skip_external_targets() {
    assert_eq!(
        link_targets(
            "[a](../x.md#y) [b](<z.md> \"title\") [c](https://e.com/d.md)\n[r]: ./ref.md\n"
        ),
        ["../x.md", "z.md", "./ref.md"]
    );
    assert_eq!(
        resolve(Path::new("docs/guide"), "../x.md").as_deref(),
        Some("docs/x.md")
    );
    assert_eq!(resolve(Path::new("docs"), "../../x.md"), None);
}
