use anyhow::Result;
use regex::Regex;

use super::artifacts::Omission;

const NAME: &str = r"[A-Za-z_]\w*";
const LABEL: &str = r#""[^"]*[^"\s][^"]*""#;

/// The header lines that only a TLA+ model has. `MODEL_LINES` in `scripts/proof_headers.py` holds
/// the same grammar and `docs/verification.md` describes it. Only the syntax is checked: whether a
/// named variable, action or set exists is not.
pub struct ModelLines {
    directive: Regex,
    grammar: Vec<Regex>,
    states_per_key: Regex,
    omits: Regex,
}

impl ModelLines {
    pub fn new() -> Result<Self> {
        let names = format!("{NAME}(?:, {NAME})*");
        let does = format!(" does {names}");
        let owns = format!(" owns {names}");
        let grammar = [
            format!(
                "^Actor: {NAME}(?: in {NAME})? {LABEL}(?:{does}(?:{owns})?|{owns}(?:{does})?)$"
            ),
            format!("^Store: {NAME} {LABEL}(?: table {names})? has {names}$"),
            format!("^(?:Ghost|Hide): {names}$"),
            format!(r"^States: {NAME}(?: = \S.*)?$"),
            format!(r"^Scenario: {NAME} {LABEL}(?: with [\w.-]+)?(?: via {names})?: \S.*$"),
        ];
        Ok(Self {
            directive: Regex::new(
                r"^(?:Actors?|Stores?|Ghosts?|Hides?|States?|Scenarios?|Omits?|Omitted):",
            )?,
            grammar: grammar
                .iter()
                .map(|line| Regex::new(line))
                .collect::<Result<_, _>>()?,
            states_per_key: Regex::new(&format!(
                r"^States: {NAME}\[(?P<key>{NAME})\] for (?P<bound>{NAME}) in {NAME}$"
            ))?,
            omits: Regex::new(&format!(
                r"^Omits: (?P<path>[\w.-]+(?:/[\w.-]+)*)::(?P<function>{NAME}) \([^\s)].*\)$"
            ))?,
        })
    }

    pub fn claims(&self, line: &str) -> bool {
        self.directive.is_match(line)
    }

    pub fn accepts(&self, line: &str) -> bool {
        let has_bound_key = self.states_per_key.captures(line).is_some_and(|found| {
            found.name("key").map(|key| key.as_str())
                == found.name("bound").map(|bound| bound.as_str())
        });
        has_bound_key
            || self.omits.is_match(line)
            || self.grammar.iter().any(|kind| kind.is_match(line))
    }

    pub fn omission(&self, line: &str) -> Option<Omission> {
        let found = self.omits.captures(line)?;
        Some(Omission {
            path: found.name("path")?.as_str().to_owned(),
            function: found.name("function")?.as_str().to_owned(),
        })
    }
}
