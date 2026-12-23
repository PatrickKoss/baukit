use std::{collections::BTreeSet, fs, path::Path};

use anyhow::{Context, Result};

use super::*;
use crate::check::{
    CheckConfig, CheckContext, CheckOptions, CheckReport, Rule, relative, run_rules, walk,
};

const LEASE: &str = "queue-lease";
const CHANNEL: &str = "queue-channel";

/// The settings of a sample check: its own key, its rules and what a waiver names.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "kebab-case", default)]
struct QueuesSection {
    lease_columns: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum QueueTarget {
    Table(String),
    Function(String),
}

impl fmt::Display for QueueTarget {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Table(name) => write!(formatter, "table `{name}`"),
            Self::Function(name) => write!(formatter, "function `{name}`"),
        }
    }
}

impl Section for QueuesSection {
    const CHECK: &'static str = "queues";
    const RULES: &'static [&'static str] = &[LEASE, CHANNEL];
    const KEYS: &'static [&'static str] = &["lease-columns"];
    type Target = QueueTarget;
}

#[derive(Debug, Deserialize)]
struct Config {
    #[serde(default)]
    queues: Settings<QueuesSection>,
}

/// Reports every line `lease <table>` and `channel <function>`, and counts the writers of each table.
struct Queues(Settings<QueuesSection>);

impl Queues {
    fn lines(root: &Path) -> Result<Vec<(Place, String)>> {
        let mut lines = Vec::new();
        for file in walk::files(root, |path| path.extension().is_some_and(|ext| ext == "q"))? {
            for (index, line) in fs::read_to_string(&file)?.lines().enumerate() {
                lines.push((
                    Place::line(relative(root, &file), index + 1),
                    line.to_owned(),
                ));
            }
        }
        Ok(lines)
    }

    fn writers(root: &Path, table: &str) -> Result<BTreeSet<String>> {
        Ok(Self::lines(root)?
            .into_iter()
            .filter(|(_, line)| line.strip_prefix("lease ") == Some(table))
            .map(|(place, _)| place.path)
            .collect())
    }
}

impl Rule for Queues {
    fn name(&self) -> &'static str {
        QueuesSection::CHECK
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let mut problems = Vec::new();
        for (place, line) in Self::lines(context.root)? {
            if let Some(table) = line.strip_prefix("lease ") {
                let target = QueueTarget::Table(table.to_owned());
                problems.push(Problem::new(LEASE, target, place, "has no model"));
            } else if let Some(function) = line.strip_prefix("channel ") {
                let target = QueueTarget::Function(function.to_owned());
                problems.push(Problem::new(CHANNEL, target, place, "has no model"));
            }
        }
        Ok(self.0.findings(problems))
    }

    fn exceptions(&self, _config: &CheckConfig, unused_waivers: usize) -> Option<String> {
        self.0.summary(unused_waivers)
    }
}

fn settings(source: &str) -> Result<Settings<QueuesSection>> {
    Ok(toml::from_str::<Config>(source)?.queues)
}

fn check(source: &str, files: &[(&str, &str)]) -> Result<CheckReport> {
    let root = tempfile::tempdir()?;
    for (path, text) in files {
        let file = root.path().join(path);
        fs::create_dir_all(file.parent().context("no parent")?)?;
        fs::write(file, text)?;
    }
    let config = CheckConfig::default();
    let context = CheckContext {
        root: root.path(),
        config: &config,
        options: CheckOptions::default(),
    };
    run_rules(&[Box::new(Queues(settings(source)?))], &context)
}

fn with_page(lines: &[&str]) -> Vec<String> {
    lines
        .iter()
        .map(|line| format!("{line}; see {SETTINGS_PAGE}"))
        .collect()
}

const MAIL_WAIVER: &str =
    "[[queues.waivers]]\nrule = \"queue-lease\"\ntable = \"mail\"\nreason = \"One worker.\"\n";
const MAIL_FINDING: &str = "queues: src/a.q:1: queue-lease: table `mail`: has no model";

#[test]
fn a_finding_fails_and_names_rule_target_and_settings_page() -> Result<()> {
    let report = check("", &[("src/a.q", "lease mail\n")])?;
    assert!(report.failed);
    let mut expected = with_page(&[MAIL_FINDING]);
    expected.push("queues: 1 finding".to_owned());
    assert_eq!(report.lines, expected);
    Ok(())
}

#[test]
fn a_waiver_accepts_its_table_and_no_other() -> Result<()> {
    let report = check(MAIL_WAIVER, &[("src/a.q", "lease mail\n")])?;
    assert!(!report.failed);
    assert_eq!(report.lines, ["queues: ok", "queues: 1 waived"]);

    let report = check(MAIL_WAIVER, &[("src/a.q", "lease mail\nlease push\n")])?;
    assert!(report.failed);
    let findings = with_page(&["queues: src/a.q:2: queue-lease: table `push`: has no model"]);
    assert_eq!(report.lines.first(), findings.first());

    let report = check(MAIL_WAIVER, &[("src/a.q", "lease mail\nchannel mail\n")])?;
    assert!(report.failed, "a waiver covers one rule and kind of target");
    Ok(())
}

#[test]
fn the_summary_counts_a_waiver_that_accepts_nothing_as_unused() -> Result<()> {
    let files = [("src/a.q", "lease mail\n")];
    let last = |source: &str| Ok::<_, anyhow::Error>(check(source, &files)?.lines.pop());
    let unmatched = MAIL_WAIVER.replace("mail", "push");
    let unexplained = MAIL_WAIVER.replace("One worker.", "");
    let unknown_rule = MAIL_WAIVER.replace("queue-lease", "queue-gone");
    for unused in [&unmatched, &unexplained, &unknown_rule] {
        assert_eq!(last(unused)?.as_deref(), Some("queues: 1 unused"));
    }
    assert_eq!(
        last(&format!("{MAIL_WAIVER}{unmatched}"))?.as_deref(),
        Some("queues: 1 waived, 1 unused")
    );
    Ok(())
}

#[test]
fn report_prints_and_passes_and_off_skips() -> Result<()> {
    let files = [("src/a.q", "lease mail\nchannel repaint\n")];
    let rule = |level: &str| {
        format!(
            "[queues.rules]\nqueue-channel = {{ level = \"{level}\", reason = \"Repaints.\" }}\n"
        )
    };
    let mail = format!("{MAIL_FINDING}; see {SETTINGS_PAGE}");
    let note = "queues: src/a.q:2: note: queue-channel: function `repaint`: has no model";

    let report = check(&format!("{}{MAIL_WAIVER}", rule("report")), &files)?;
    assert!(!report.failed);
    let mut expected = with_page(&[note]);
    expected.extend([
        "queues: ok".to_owned(),
        "queues: 1 waived, 1 rule on report".to_owned(),
    ]);
    assert_eq!(report.lines, expected);

    let report = check(&rule("off"), &files)?;
    assert_eq!(
        report.lines,
        [mail.as_str(), "queues: 1 finding", "queues: 1 rule off"]
    );

    let whole = |level: &str| format!("[queues]\nlevel = \"{level}\"\nlevel-reason = \"Trial.\"\n");
    let report = check(&whole("report"), &files)?;
    assert!(!report.failed);
    assert_eq!(report.lines.len(), 4);
    assert_eq!(
        report.lines.last().map(String::as_str),
        Some("queues: level report")
    );

    let report = check(&whole("off"), &files)?;
    assert_eq!(report.lines, ["queues: ok", "queues: level off"]);

    let one_enforced = format!(
        "{}[queues.rules]\nqueue-lease = {{ level = \"enforce\" }}\n",
        whole("off")
    );
    let report = check(&one_enforced, &files)?;
    assert_eq!(
        report.lines,
        [mail.as_str(), "queues: 1 finding", "queues: level off"]
    );
    Ok(())
}

#[test]
fn exclude_hides_findings_but_the_check_still_sees_the_files() -> Result<()> {
    let source = "[queues]\nexclude = [{ paths = \"old/**\", reason = \"Runs by hand.\" }]\n";
    let report = check(source, &[("old/deep/a.q", "lease mail\n")])?;
    assert!(!report.failed);
    assert_eq!(report.lines, ["queues: ok", "queues: 1 path excluded"]);

    let root = tempfile::tempdir()?;
    for directory in ["old", "src"] {
        fs::create_dir(root.path().join(directory))?;
        fs::write(root.path().join(directory).join("a.q"), "lease mail\n")?;
    }
    let writers = Queues::writers(root.path(), "mail")?;
    assert_eq!(
        writers.into_iter().collect::<Vec<_>>(),
        ["old/a.q", "src/a.q"]
    );
    Ok(())
}

#[test]
fn exclude_hides_a_problem_only_when_it_covers_every_place() -> Result<()> {
    let settings =
        settings("[queues]\nexclude = [{ paths = \"old/*.q\", reason = \"Runs by hand.\" }]\n")?;
    let problem = || {
        let target = QueueTarget::Table("mail".to_owned());
        Problem::new(LEASE, target, Place::file("old/a.q"), "has no model")
    };
    assert_eq!(settings.findings(vec![problem()]), []);
    let both = problem().also_at(Place::line("src/b.q", 7));
    let lines: Vec<String> = settings
        .findings(vec![both])
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        lines,
        with_page(&["queues: src/b.q:7: queue-lease: table `mail`: has no model"])
    );
    Ok(())
}

#[test]
fn a_bad_entry_fails_and_is_named() -> Result<()> {
    let cases = [
        (
            "[queues]\nlevel = \"off\"\n",
            "the level of [queues] has no level-reason; say why the check does not fail",
        ),
        (
            "[queues]\nlevel-reason = \"Trial.\"\n",
            "[queues] has a level-reason but no lower level; remove it",
        ),
        (
            "[queues.rules]\nqueue-lease = { level = \"report\", reason = \" \" }\n",
            "the level of the rule `queue-lease` in [queues.rules] has no reason; say why the rule does not fail",
        ),
        (
            "[queues.rules]\nqueue-gone = { level = \"report\", reason = \"r\" }\n",
            "[queues.rules] names the unknown rule `queue-gone`; known rules: queue-lease, queue-channel",
        ),
        (
            "[queues]\nexclude = [{ paths = \"src/**\" }]\n",
            "the queues exclude for `src/**` has no reason; say why findings there are acceptable",
        ),
        (
            "[queues]\nexclude = [{ paths = \"gone/**\", reason = \"r\" }]\n",
            "the queues exclude for `gone/**` matches no finding; remove it",
        ),
        (
            "[[queues.waivers]]\nrule = \"queue-lease\"\ntable = \"mail\"\n",
            "the queues waiver for table `mail` (queue-lease) has no reason; say why the finding is acceptable",
        ),
        (
            "[[queues.waivers]]\nrule = \"queue-gone\"\ntable = \"mail\"\nreason = \"r\"\n",
            "the queues waiver for table `mail` names the unknown rule `queue-gone`; known rules: queue-lease, queue-channel",
        ),
        (
            "[[queues.waivers]]\nrule = \"queue-lease\"\ntable = \"*\"\nreason = \"r\"\n",
            "the queues waiver for table `*` (queue-lease) matches no finding; remove it",
        ),
    ];
    for (source, message) in cases {
        let report = check(source, &[("src/a.q", "lease mail\n")])?;
        assert!(report.failed, "{source}");
        let settings_error = format!("queues: baukit-check.toml: {message}; see {SETTINGS_PAGE}");
        let finding = format!("{MAIL_FINDING}; see {SETTINGS_PAGE}");
        assert_eq!(
            report.lines.get(..2),
            Some([settings_error, finding].as_slice()),
            "{source}"
        );
    }
    Ok(())
}

#[test]
fn an_exception_of_a_rule_that_is_off_is_not_stale() -> Result<()> {
    let off = "[queues.rules]\nqueue-lease = { level = \"off\", reason = \"r\" }\n";
    let exclude = "[queues]\nexclude = [{ paths = \"src/**\", reason = \"r\" }]\n";
    let report = check(
        &format!("{exclude}{off}{MAIL_WAIVER}"),
        &[("src/a.q", "lease mail\n")],
    )?;
    assert!(!report.failed, "{:?}", report.lines);
    Ok(())
}

#[test]
fn a_command_judges_only_the_waivers_of_its_own_rules() -> Result<()> {
    let source = format!(
        "{MAIL_WAIVER}[[queues.waivers]]\nrule = \"queue-channel\"\nfunction = \"repaint\"\nreason = \"Repaints.\"\n[[queues.exclude]]\npaths = \"old/**\"\nreason = \"Runs by hand.\"\n"
    );
    let settings = settings(&source)?;
    let mail = || {
        let target = QueueTarget::Table("mail".to_owned());
        Problem::new(LEASE, target, Place::file("src/a.q"), "has no model")
    };
    let repaint = || {
        let target = QueueTarget::Function("repaint".to_owned());
        Problem::new(CHANNEL, target, Place::file("src/a.q"), "has no model")
    };
    let lines = |rule, problems| -> Vec<String> {
        settings
            .findings_of(&[rule], problems)
            .iter()
            .map(ToString::to_string)
            .collect()
    };

    assert_eq!(lines(LEASE, vec![mail()]), [""; 0]);
    assert_eq!(lines(CHANNEL, vec![repaint()]), [""; 0]);
    assert_eq!(
        lines(LEASE, Vec::new()),
        with_page(&[
            "queues: baukit-check.toml: the queues waiver for table `mail` (queue-lease) matches no finding; remove it"
        ])
    );
    assert_eq!(
        lines(CHANNEL, Vec::new()),
        with_page(&[
            "queues: baukit-check.toml: the queues waiver for function `repaint` (queue-channel) matches no finding; remove it"
        ])
    );
    Ok(())
}

#[test]
fn a_key_no_check_knows_is_an_error_that_names_the_entry() -> Result<()> {
    let cases = [
        (
            "[queues]\nleese-columns = []\n",
            "[queues] has the unknown key `leese-columns`; known keys: lease-columns, exclude, level",
        ),
        ("[queues]\nlease-columns = 3\n", "[queues]: invalid type"),
        ("[queues]\nlevel = \"warn\"\n", "unknown variant `warn`"),
        (
            "[queues]\nexclude = [{ path = \"a\", reason = \"r\" }]\n",
            "unknown field `path`",
        ),
        (
            "[queues]\nexclude = [{ paths = \"a[\", reason = \"r\" }]\n",
            "the queues exclude for `a[`",
        ),
        (
            "[queues.rules]\nqueue-lease = { level = \"off\", why = \"r\" }\n",
            "unknown field `why`",
        ),
        (
            "[[queues.waivers]]\nrule = \"queue-lease\"\ntable = \"mail\"\nnote = \"x\"\nreason = \"r\"\n",
            "the queues waiver for the rule `queue-lease` (note = \"x\", table = \"mail\")",
        ),
        (
            "[[queues.waivers]]\nrule = \"queue-lease\"\ntabel = \"mail\"\nreason = \"r\"\n",
            "the queues waiver for the rule `queue-lease` (tabel = \"mail\"): unknown variant `tabel`",
        ),
    ];
    for (source, message) in cases {
        let error = settings(source).err().context(source)?.to_string();
        assert!(error.contains(message), "{source}\n{error}");
    }
    let known = settings("[queues]\nlease-columns = [\"held_until\"]\n")?;
    assert_eq!(known.own.lease_columns, ["held_until"]);
    Ok(())
}

/// Every table with a `level` or `rules` uses the shared shape, so a new section is covered too.
fn lowered_levels(config: &toml::Table) -> Vec<String> {
    let is_lowered =
        |value: Option<&toml::Value>| value.is_some_and(|level| level.as_str() != Some("enforce"));
    let mut lowered = Vec::new();
    for (check, section) in config {
        if is_lowered(section.get("level")) {
            lowered.push(check.clone());
        }
        let rules = section.get("rules").and_then(toml::Value::as_table);
        for (rule, own) in rules.into_iter().flatten() {
            if is_lowered(own.get("level")) {
                lowered.push(format!("{check}.rules.{rule}"));
            }
        }
    }
    lowered
}

#[test]
fn baukit_itself_lowers_no_level() -> Result<()> {
    let sample = "[a]\nlevel = \"report\"\n[b.rules]\nx = { level = \"off\" }\ny = { level = \"enforce\" }\n[c]\nlevel = \"enforce\"\nrules = [\"dir\"]\n";
    assert_eq!(lowered_levels(&toml::from_str(sample)?), ["a", "b.rules.x"]);

    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(CONFIG_FILE);
    let own: toml::Table = toml::from_str(&fs::read_to_string(file)?)?;
    assert_eq!(lowered_levels(&own), Vec::<String>::new());
    Ok(())
}
