use std::fs;

use anyhow::Result;

use super::*;
use crate::check::{CheckConfig, CheckOptions};

const ADR: &str = "# ADR 0001: Keep it small\n\n## Status\n\nAccepted, 2026-12-07.\n\n## Decision\n\nSmall.\n\n## Enforced by\n\nA test.\n\n## History\n\nNone.\n";
const THREAT_ROW: &str = "| Items | content | TODO(owner) |\n";

const DAYS_LEFT: i64 = 60;
const TRACKER_NAME: &str = "tracker: the name says plan, audit, upgrade, adoption, results, validation, handover or a date; an open plan lives in docs/plans/<slug>.md, and finished work goes: file open items as issues, then delete the file";

fn open_plan(days_left: i64) -> Result<String> {
    let end = CivilDate::today()?.add_days(days_left);
    Ok(format!(
        "# Next\n\nIssue: https://example.com/team/app/issues/7\nEnd: {end}\n\n- [ ] open\n- [x] done\n"
    ))
}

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
    product.write("docs/plans/next.md", &open_plan(DAYS_LEFT)?)?;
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
fn an_open_plan_needs_an_issue_and_an_end_date_within_sixty_days() -> Result<()> {
    let product = Product::new()?;
    for (slug, text) in [
        ("bare", "# Bare\n\n- [ ] open\n".to_owned()),
        ("far", open_plan(DAYS_LEFT + 1)?),
        ("fine", open_plan(0)?),
        ("late", open_plan(-1)?),
    ] {
        product.write(&format!("docs/plans/{slug}.md"), &text)?;
    }
    assert_eq!(
        product.findings()?,
        [
            "docs: docs/plans/bare.md: plan: no link to an issue; add `Issue: https://.../issues/N`",
            "docs: docs/plans/bare.md: plan: no end date; add `End: YYYY-MM-DD`, at most 60 days from today",
            "docs: docs/plans/far.md: plan: the end date is more than 60 days away",
            "docs: docs/plans/late.md: plan: the end date has passed; finish and delete the plan, or set a new end date",
        ]
    );
    Ok(())
}

#[test]
fn code_that_reads_a_plan_fails() -> Result<()> {
    let product = Product::new()?;
    product.write(
        "backend/tests/contract.rs",
        "// see docs/plans/old.md\nconst PLAN: &str = include_str!(\"../../docs/plans/next.md\");\n",
    )?;
    product.write("scripts/lint.sh", "grep -r x docs/plans/\n")?;
    assert_eq!(
        product.findings()?,
        [
            "docs: backend/tests/contract.rs:2: plan-reference: code reads a file in docs/plans/, which goes when the plan is done; move what the code needs out of the plan"
        ]
    );
    Ok(())
}

#[test]
fn names_of_finished_work_fail() -> Result<()> {
    let trackers = [
        "ADOPTION_PLAN.md",
        "QA_UX_AUDIT.md",
        "backend/docs/load-results.md",
        "baukit-0.30-upgrade.md",
        "mobile/docs/release-validation.md",
        "openspec/handover.md",
        "web/docs/layout-2026-11-03.md",
        "web/docs/layout-review-round-2.md",
        "web/docs/night-M9-qa.md",
    ];
    let product = Product::new()?;
    for name in trackers {
        product.write(name, "# Title\n")?;
    }
    for name in [
        "mobile/docs/audit-log.md",
        "mobile/docs/weekly-plan.md",
        "mobile/docs/native-qa.md",
        "mobile/docs/plans/README.md",
        "services/upstream/docs/old-plan.md",
        "services/notes/handover.md",
    ] {
        product.write(name, "# Title\n")?;
    }
    product.write(
        DOCS_INDEX,
        "- [Threat](threat-model.md)\n- [Alert](runbooks/audit.md)\n- [Outage](incidents/2026-11-03-outage.md)\n",
    )?;
    product.write("docs/runbooks/audit.md", "# Audit\n")?;
    product.write("docs/incidents/2026-11-03-outage.md", "# Outage\n")?;
    assert_eq!(
        product.findings()?,
        trackers.map(|path| format!("docs: {path}: {TRACKER_NAME}"))
    );
    Ok(())
}

#[test]
fn folders_for_records_of_work_fail() -> Result<()> {
    let product = Product::new()?;
    product.write("web/docs/evidence/login.md", "# Login\n")?;
    product.write("web/fixtures/evidence/login.md", "# Fixture\n")?;
    assert_eq!(
        product.findings()?,
        [
            "docs: web/docs/evidence/login.md: tracker: `evidence/` holds records of finished work, which git keeps; move what is still true into a guide, an ADR or an issue, then delete the file"
        ]
    );
    Ok(())
}

#[test]
fn text_that_tracks_work_fails() -> Result<()> {
    let product = Product::new()?;
    for (name, text) in [
        (
            "commits",
            "Landed in `1a2b3c4`, `2b3c4d5` and `3c4d5e6f`.\n",
        ),
        (
            "log",
            "## Work log\n\n- 2026-11-01: started\n- 2026-11-02: stopped\n\n## Use\n",
        ),
        (
            "milestones",
            "## M8.1 Login\n\n## M8.2 Logout\n\n### M8.3 Reset\n",
        ),
        (
            "status",
            "| Task | Status |\n|---|---|\n| a | done |\n| b | **Landed** in main |\n| c | running |\n",
        ),
    ] {
        product.write(&format!("web/docs/{name}.md"), text)?;
    }
    let finding = |name: &str, sign: &str| {
        format!(
            "docs: web/docs/{name}.md: status-log: tracks work instead of describing the product: {sign}; file open items as issues and keep only what is true today"
        )
    };
    assert_eq!(
        product.findings()?,
        [
            finding("commits", "commit hashes"),
            finding("log", "a log with dated entries"),
            finding("milestones", "milestone IDs in headings"),
            finding("status", "a status column with running, done or landed"),
        ]
    );
    Ok(())
}

#[test]
fn docs_about_states_and_hashes_pass() -> Result<()> {
    let product = Product::new()?;
    product.write(
        "web/docs/jobs.md",
        "| Status | Meaning |\n|---|---|\n| `queued` | waits |\n| `running` | works |\n| `done` | ended |\n| `landed` | moved |\n\n## Audit log\n\nEach entry has a date.\n\n```text\n1a2b3c4 2b3c4d5 3c4d5e6\n```\n",
    )?;
    assert_eq!(product.findings()?, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_baukit_version_other_than_the_pin_fails() -> Result<()> {
    let product = Product::new()?;
    product.write(MANIFEST, "template_version = \"0.40.1\"\n")?;
    product.write(
        "README.md",
        "Built on baukit 0.40.1.\nUses baukit v0.39.0 for now.\nAnd baukit 0.38.0.\n",
    )?;
    product.write("CHANGELOG.md", "- Moved to baukit 0.39.0.\n")?;
    product.write("docs/incidents/outage.md", "Ran baukit 0.39.0.\n")?;
    product.write(
        "docs/plans/sync.md",
        &format!("{}- [ ] Leave baukit 0.39.0\n", open_plan(30)?),
    )?;
    product.write(
        DOCS_INDEX,
        "- [Threat](threat-model.md)\n- [Outage](incidents/outage.md)\n",
    )?;
    assert_eq!(
        product.findings()?,
        [
            "docs: README.md:2: stale-version: names baukit 0.39.0, but baukit.toml pins 0.40.1 (and 1 more line); drop the version or the sentence"
        ]
    );
    Ok(())
}

#[test]
fn a_doc_over_the_line_limit_fails_without_a_waiver() -> Result<()> {
    let product = Product::new()?;
    product.write("web/docs/fits.md", &"line\n".repeat(400))?;
    product.write("web/docs/long.md", &"line\n".repeat(401))?;
    product.write("CHANGELOG.md", &"line\n".repeat(401))?;
    assert_eq!(
        product.findings()?,
        [
            "docs: web/docs/long.md: length: 401 lines, over the limit of 400; cut what the code already says or split it by reader"
        ]
    );
    let config = waivers(
        "[[docs.waivers]]\npath = \"web/docs/long.md\"\nkind = \"length\"\nreason = \"the law's own text\"\n",
    )?;
    assert_eq!(product.findings_with(&config)?, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_higher_line_limit_needs_a_reason() -> Result<()> {
    let product = Product::new()?;
    product.write("web/docs/long.md", &"line\n".repeat(401))?;
    let findings = |settings: &str| product.findings_with(&toml::from_str(settings)?);
    assert_eq!(
        findings("[docs]\nmax-lines = 401\nmax-lines-reason = \"One long reference.\"\n")?,
        [
            "docs: baukit-check.toml: note: `[docs] max-lines = 401` (default 400): One long reference."
        ]
    );
    for unexplained in ["", "max-lines-reason = \" \"\n"] {
        assert_eq!(
            findings(&format!("[docs]\nmax-lines = 401\n{unexplained}"))?,
            [
                "docs: baukit-check.toml: `[docs] max-lines = 401` raises the default of 400 without a `max-lines-reason`",
                "docs: web/docs/long.md: length: 401 lines, over the limit of 400; cut what the code already says or split it by reader"
            ]
        );
    }
    Ok(())
}

#[test]
fn a_reason_without_a_higher_line_limit_fails() -> Result<()> {
    let product = Product::new()?;
    let config = waivers("[docs]\nmax-lines = 300\nmax-lines-reason = \"Short docs.\"\n")?;
    assert_eq!(
        product.findings_with(&config)?,
        [
            "docs: baukit-check.toml: `[docs] max-lines-reason` explains no raise, `max-lines` is at most the default of 400; remove it"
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
