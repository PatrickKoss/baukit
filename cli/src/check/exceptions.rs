//! The settings every check with named rules shares in `baukit-check.toml`: `level`, `rules`,
//! `exclude` and `waivers`.
//!
//! A check plugs in with three steps, as `exceptions_tests.rs` does:
//!
//! 1. It implements [`Section`] for the struct with its own keys and adds
//!    `pub <section>: Settings<ItsSection>` with `#[serde(default)]` to `CheckConfig`.
//! 2. Its `Rule::run` scans every file, also the excluded ones, and returns
//!    [`Settings::findings`] of the [`Problem`]s. [`Settings::runs`] skips the scan of a rule that
//!    is off.
//! 3. Its `Rule::exceptions` returns [`Settings::summary`].

use std::{collections::BTreeMap, fmt, path::Path};

use globset::{GlobBuilder, GlobMatcher};
use serde::{Deserialize, de::DeserializeOwned};

use super::{CONFIG_FILE, Finding};

/// The guide page that explains every key.
pub const SETTINGS_PAGE: &str =
    "https://github.com/PatrickKoss/baukit/blob/main/docs/guide/check-settings.md";
const SHARED_KEYS: &[&str] = &["exclude", "level", "level-reason", "rules", "waivers"];

/// The part of a check's settings that differs from the other checks. The struct that implements it
/// holds the check's own keys.
pub trait Section: Clone + fmt::Debug + Default + DeserializeOwned {
    /// The check's name, which is also its table in `baukit-check.toml`.
    const CHECK: &'static str;
    const RULES: &'static [&'static str];
    /// The keys of `Self` as written in the file.
    const KEYS: &'static [&'static str] = &[];
    /// What one waiver names.
    type Target: Target;
}

/// What a waiver names besides its rule, such as a table or a path. `Display` prints it in
/// findings. A struct needs `#[serde(deny_unknown_fields)]`; an enum with one key per kind rejects
/// other keys by itself.
pub trait Target: Clone + fmt::Debug + PartialEq + fmt::Display + DeserializeOwned {}

impl<T: Clone + fmt::Debug + PartialEq + fmt::Display + DeserializeOwned> Target for T {}

/// The target of checks whose findings are about one file: `path = "docs/long.md"`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PathTarget {
    /// Repository-relative path.
    pub path: String,
}

impl fmt::Display for PathTarget {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "`{}`", self.path)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[cfg_attr(test, derive(serde::Serialize))]
#[serde(rename_all = "kebab-case")]
pub enum Level {
    /// A finding fails the check.
    #[default]
    Enforce,
    /// A finding is printed as a note.
    Report,
    /// The rule does not run.
    Off,
}

#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(test, derive(serde::Serialize))]
#[serde(deny_unknown_fields)]
struct RuleLevel {
    level: Level,
    reason: Option<String>,
}

#[derive(Debug, Clone)]
struct Exclude {
    paths: GlobMatcher,
    reason: Option<String>,
}

impl Exclude {
    fn covers(&self, place: &Place) -> bool {
        has_reason(self.reason.as_deref()) && self.paths.is_match(Path::new(&place.path))
    }
}

/// One accepted finding. Without a reason it accepts nothing and is itself a finding.
#[derive(Debug, Clone)]
pub struct Waiver<T> {
    pub rule: String,
    pub target: T,
    pub reason: Option<String>,
}

/// The settings of one check, read from its table in `baukit-check.toml`.
#[derive(Debug, Clone, Deserialize)]
#[serde(try_from = "RawSettings", bound = "")]
pub struct Settings<S: Section> {
    level: Level,
    level_reason: Option<String>,
    exclude: Vec<Exclude>,
    rules: BTreeMap<String, RuleLevel>,
    waivers: Vec<Waiver<S::Target>>,
    pub own: S,
}

impl<S: Section> Default for Settings<S> {
    fn default() -> Self {
        Self {
            level: Level::default(),
            level_reason: None,
            exclude: Vec::new(),
            rules: BTreeMap::new(),
            waivers: Vec::new(),
            own: S::default(),
        }
    }
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(serde::Serialize))]
#[serde(rename_all = "kebab-case")]
struct RawSettings {
    #[serde(default)]
    level: Level,
    level_reason: Option<String>,
    #[serde(default)]
    exclude: Vec<RawExclude>,
    #[serde(default)]
    rules: BTreeMap<String, RuleLevel>,
    #[serde(default)]
    waivers: Vec<RawWaiver>,
    #[serde(flatten)]
    own: toml::Table,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(serde::Serialize))]
#[serde(deny_unknown_fields)]
struct RawExclude {
    paths: String,
    reason: Option<String>,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(serde::Serialize))]
struct RawWaiver {
    rule: String,
    reason: Option<String>,
    #[serde(flatten)]
    target: toml::Table,
}

impl<S: Section> TryFrom<RawSettings> for Settings<S> {
    type Error = String;

    fn try_from(raw: RawSettings) -> Result<Self, String> {
        Ok(Self {
            level: raw.level,
            level_reason: raw.level_reason,
            exclude: raw
                .exclude
                .into_iter()
                .map(|exclude| parse_exclude(S::CHECK, exclude))
                .collect::<Result<_, _>>()?,
            rules: raw.rules,
            waivers: raw
                .waivers
                .into_iter()
                .map(|waiver| parse_waiver(S::CHECK, waiver))
                .collect::<Result<_, _>>()?,
            own: parse_own::<S>(raw.own)?,
        })
    }
}

fn parse_exclude(check: &str, raw: RawExclude) -> Result<Exclude, String> {
    let glob = GlobBuilder::new(&raw.paths)
        .literal_separator(true)
        .build()
        .map_err(|error| format!("the {check} exclude for `{}`: {error}", raw.paths))?;
    Ok(Exclude {
        paths: glob.compile_matcher(),
        reason: raw.reason,
    })
}

fn parse_waiver<T: Target>(check: &str, raw: RawWaiver) -> Result<Waiver<T>, String> {
    let written: Vec<String> = raw
        .target
        .iter()
        .map(|(key, value)| format!("{key} = {value}"))
        .collect();
    let target = raw.target.try_into().map_err(|error: toml::de::Error| {
        format!(
            "the target of the {check} waiver for the rule `{}` ({}): {}",
            raw.rule,
            written.join(", "),
            error.message()
        )
    })?;
    Ok(Waiver {
        rule: raw.rule,
        target,
        reason: raw.reason,
    })
}

fn parse_own<S: Section>(own: toml::Table) -> Result<S, String> {
    if let Some(unknown) = own.keys().find(|key| !S::KEYS.contains(&key.as_str())) {
        return Err(format!(
            "[{}] has the unknown key `{unknown}`; known keys: {}",
            S::CHECK,
            [S::KEYS, SHARED_KEYS].concat().join(", ")
        ));
    }
    own.try_into()
        .map_err(|error: toml::de::Error| format!("[{}]: {}", S::CHECK, error.message()))
}

/// A place a problem is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    path: String,
    line: Option<usize>,
}

impl Place {
    pub fn file(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            line: None,
        }
    }

    pub fn line(path: impl Into<String>, line: usize) -> Self {
        Self {
            path: path.into(),
            line: Some(line),
        }
    }
}

/// What a rule found, before the settings decide whether it fails, is only printed or is hidden.
#[derive(Debug, Clone)]
pub struct Problem<T> {
    rule: &'static str,
    target: T,
    places: Vec<Place>,
    message: String,
}

impl<T: Target> Problem<T> {
    pub fn new(rule: &'static str, target: T, place: Place, message: impl Into<String>) -> Self {
        Self {
            rule,
            target,
            places: vec![place],
            message: message.into(),
        }
    }

    /// Adds a place. `exclude` hides the problem only when it covers every place.
    #[must_use]
    pub fn also_at(mut self, place: Place) -> Self {
        self.places.push(place);
        self
    }
}

/// A problem a [`Waiver`] can accept.
pub trait Waivable {
    type Target: Target;
    fn rule(&self) -> &str;
    fn target(&self) -> &Self::Target;
}

impl<T: Target> Waivable for Problem<T> {
    type Target = T;

    fn rule(&self) -> &str {
        self.rule
    }

    fn target(&self) -> &T {
        &self.target
    }
}

impl<T: Target> Waiver<T> {
    fn accepts(&self, problem: &impl Waivable<Target = T>) -> bool {
        has_reason(self.reason.as_deref())
            && self.rule == problem.rule()
            && self.target == *problem.target()
    }

    fn finding(&self, check: &'static str, what: &str) -> Finding {
        let message = format!(
            "the {check} waiver for {} ({}) {what}",
            self.target, self.rule
        );
        Finding::error(check, CONFIG_FILE, message).about_unused_waiver()
    }
}

/// Splits `problems` into findings about the waivers themselves and the problems no waiver accepts.
pub fn waive<'a, P: Waivable>(
    check: &'static str,
    waivers: impl IntoIterator<Item = &'a Waiver<P::Target>>,
    problems: Vec<P>,
) -> (Vec<Finding>, Vec<P>)
where
    P::Target: 'a,
{
    let (valid, unexplained): (Vec<_>, Vec<_>) = waivers
        .into_iter()
        .partition(|waiver| has_reason(waiver.reason.as_deref()));
    let mut findings: Vec<Finding> = unexplained
        .iter()
        .map(|waiver| waiver.finding(check, "has no reason; say why the finding is acceptable"))
        .collect();
    findings.extend(
        valid
            .iter()
            .filter(|waiver| !problems.iter().any(|problem| waiver.accepts(problem)))
            .map(|waiver| waiver.finding(check, "matches no finding; remove it")),
    );
    let open = problems
        .into_iter()
        .filter(|problem| !valid.iter().any(|waiver| waiver.accepts(problem)))
        .collect();
    (findings, open)
}

/// `docs: 2 waived, 1 unused`, or nothing without waivers.
#[must_use]
pub fn waived_summary(check: &str, waivers: usize, unused: usize) -> Option<String> {
    summary_line(check, waiver_counts(waivers, unused))
}

fn waiver_counts(waivers: usize, unused: usize) -> [Option<String>; 2] {
    let shown = |count: usize, state: &str| (count > 0).then(|| format!("{count} {state}"));
    [
        shown(waivers.saturating_sub(unused), "waived"),
        shown(unused, "unused"),
    ]
}

fn summary_line(check: &str, parts: impl IntoIterator<Item = Option<String>>) -> Option<String> {
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    (!parts.is_empty()).then(|| format!("{check}: {}", parts.join(", ")))
}

fn counted(count: usize, noun: &str, state: &str) -> Option<String> {
    match count {
        0 => None,
        1 => Some(format!("1 {noun} {state}")),
        more => Some(format!("{more} {noun}s {state}")),
    }
}

fn has_reason(reason: Option<&str>) -> bool {
    reason.is_some_and(|reason| !reason.trim().is_empty())
}

impl<S: Section> Settings<S> {
    /// Whether `rule` runs. A rule's own level wins over the level of the check.
    #[must_use]
    pub fn runs(&self, rule: &str) -> bool {
        self.level(rule) != Level::Off
    }

    /// A lower level without a reason is a finding and lowers nothing.
    fn level(&self, rule: &str) -> Level {
        let explained = |level: Level, reason: Option<&str>| {
            (level == Level::Enforce || has_reason(reason)).then_some(level)
        };
        self.rules
            .get(rule)
            .and_then(|own| explained(own.level, own.reason.as_deref()))
            .or_else(|| explained(self.level, self.level_reason.as_deref()))
            .unwrap_or_default()
    }

    /// Applies the settings to everything the check found, and reports settings that have no
    /// reason, name an unknown rule or match nothing.
    ///
    /// Pass the problems of excluded files too. An excluded path or a waiver counts as stale only
    /// when the rules it could match ran.
    #[must_use]
    pub fn findings(&self, problems: Vec<Problem<S::Target>>) -> Vec<Finding> {
        self.findings_of(S::RULES, problems)
    }

    /// [`Settings::findings`] of a command that runs only `rules`. The waivers of the other rules
    /// belong to another command, so this one does not judge them.
    #[must_use]
    pub fn findings_of(&self, rules: &[&str], problems: Vec<Problem<S::Target>>) -> Vec<Finding> {
        let problems: Vec<_> = problems
            .into_iter()
            .filter(|problem| self.runs(problem.rule))
            .collect();
        let mut findings = self.level_findings();
        findings.extend(self.exclude_findings(rules, &problems));
        findings.extend(self.unknown_rule_waivers());
        let (waiver_findings, open) = waive(S::CHECK, self.testable_waivers(rules), problems);
        findings.extend(waiver_findings);
        findings.extend(open.iter().filter_map(|problem| self.finding(problem)));
        for finding in &mut findings {
            finding.message.push_str("; see ");
            finding.message.push_str(SETTINGS_PAGE);
        }
        findings
    }

    /// Names the exceptions, such as `protocols: 2 waived, 1 path excluded, 1 rule on report`.
    #[must_use]
    pub fn summary(&self, unused_waivers: usize) -> Option<String> {
        let rules_at = |level| {
            self.rules
                .values()
                .filter(|rule| rule.level == level)
                .count()
        };
        let check_level = match self.level {
            Level::Enforce => None,
            Level::Report => Some("level report".to_owned()),
            Level::Off => Some("level off".to_owned()),
        };
        let [waived, unused] = waiver_counts(self.waivers.len(), unused_waivers);
        summary_line(
            S::CHECK,
            [
                check_level,
                waived,
                unused,
                counted(self.exclude.len(), "path", "excluded"),
                counted(rules_at(Level::Report), "rule", "on report"),
                counted(rules_at(Level::Off), "rule", "off"),
            ],
        )
    }

    /// A finding at the level of `rule` that no waiver or exclude can accept, such as a count over
    /// a limit.
    #[must_use]
    pub fn at_level(&self, rule: &str, path: &str, message: String) -> Option<Finding> {
        match self.level(rule) {
            Level::Enforce => Some(Finding::error(S::CHECK, path, message)),
            Level::Report => Some(Finding::note(S::CHECK, path, message)),
            Level::Off => None,
        }
    }

    fn finding(&self, problem: &Problem<S::Target>) -> Option<Finding> {
        let place = problem
            .places
            .iter()
            .find(|place| !self.exclude.iter().any(|exclude| exclude.covers(place)))?;
        let message = format!("{}: {}: {}", problem.rule, problem.target, problem.message);
        let finding = self.at_level(problem.rule, &place.path, message)?;
        Some(match place.line {
            Some(line) => finding.at_line(line),
            None => finding,
        })
    }

    fn level_findings(&self) -> Vec<Finding> {
        let mut found = Vec::new();
        if self.level != Level::Enforce && !has_reason(self.level_reason.as_deref()) {
            found.push(settings_error::<S>(format!(
                "the level of [{}] has no level-reason; say why the check does not fail",
                S::CHECK
            )));
        }
        if self.level == Level::Enforce && self.level_reason.is_some() {
            found.push(settings_error::<S>(format!(
                "[{}] has a level-reason but no lower level; remove it",
                S::CHECK
            )));
        }
        for (rule, own) in &self.rules {
            if !S::RULES.contains(&rule.as_str()) {
                found.push(settings_error::<S>(format!(
                    "[{}.rules] names {}",
                    S::CHECK,
                    unknown_rule::<S>(rule)
                )));
            } else if own.level != Level::Enforce && !has_reason(own.reason.as_deref()) {
                found.push(settings_error::<S>(format!(
                    "the level of the rule `{rule}` in [{}.rules] has no reason; say why the rule does not fail",
                    S::CHECK
                )));
            }
        }
        found
    }

    fn exclude_findings(&self, rules: &[&str], problems: &[Problem<S::Target>]) -> Vec<Finding> {
        let every_rule_runs = S::RULES
            .iter()
            .all(|rule| rules.contains(rule) && self.runs(rule));
        self.exclude
            .iter()
            .filter_map(|exclude| {
                let what = if !has_reason(exclude.reason.as_deref()) {
                    "has no reason; say why findings there are acceptable"
                } else if every_rule_runs
                    && !problems
                        .iter()
                        .flat_map(|problem| &problem.places)
                        .any(|place| exclude.covers(place))
                {
                    "matches no finding; remove it"
                } else {
                    return None;
                };
                Some(settings_error::<S>(format!(
                    "the {} exclude for `{}` {what}",
                    S::CHECK,
                    exclude.paths.glob()
                )))
            })
            .collect()
    }

    fn unknown_rule_waivers(&self) -> impl Iterator<Item = Finding> {
        self.waivers
            .iter()
            .filter(|waiver| !S::RULES.contains(&waiver.rule.as_str()))
            .map(|waiver| {
                settings_error::<S>(format!(
                    "the {} waiver for {} names {}",
                    S::CHECK,
                    waiver.target,
                    unknown_rule::<S>(&waiver.rule)
                ))
                .about_unused_waiver()
            })
    }

    /// Waivers of `rules`, without the explained ones of a rule that is off: nothing can match those.
    fn testable_waivers(&self, rules: &[&str]) -> impl Iterator<Item = &Waiver<S::Target>> {
        self.waivers.iter().filter(move |waiver| {
            rules.contains(&waiver.rule.as_str())
                && (self.runs(&waiver.rule) || !has_reason(waiver.reason.as_deref()))
        })
    }
}

fn settings_error<S: Section>(message: String) -> Finding {
    Finding::error(S::CHECK, CONFIG_FILE, message)
}

fn unknown_rule<S: Section>(rule: &str) -> String {
    format!(
        "the unknown rule `{rule}`; known rules: {}",
        S::RULES.join(", ")
    )
}

#[cfg(test)]
#[path = "exceptions_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "settings_page_tests.rs"]
mod settings_page;
