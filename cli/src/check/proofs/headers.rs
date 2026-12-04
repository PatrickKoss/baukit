use std::{fmt, path::Path};

use anyhow::Result;
use regex::Regex;

use super::source::Source;

const FUNCTION: &str = r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:(?:default|const|async|unsafe|open|closed|spec|proof|exec|broadcast)\s+)*fn\s+(?P<name>\w+)";

/// Parses proof headers with the grammar of `scripts/proof_headers.py`.
/// `fixtures/proof-headers/cases.json` holds the cases both parsers must agree on.
pub struct HeaderParser {
    proof_attribute: Regex,
    attribute: Regex,
    function: Regex,
    fuzz_target: Regex,
    bounds: Regex,
    plan_id: Regex,
    directive: Regex,
    guards: Regex,
    mutant: Regex,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mutant {
    pub file: String,
    pub old: String,
    pub new: String,
}

#[derive(Debug)]
pub struct Proof {
    pub path: String,
    pub line: usize,
    pub name: String,
    pub plan_id: Option<String>,
    pub bounds: Option<String>,
    pub guards: Vec<String>,
    pub mutants: Vec<Mutant>,
    pub malformed: Vec<String>,
    pub is_kani: bool,
}

/// A header on an item that is no proof.
#[derive(Debug)]
pub struct Misplaced {
    pub path: String,
    pub line: Option<usize>,
    pub message: String,
}

impl fmt::Display for Misplaced {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.path)?;
        if let Some(line) = self.line {
            write!(formatter, ":{line}")?;
        }
        write!(formatter, ": {}", self.message)
    }
}

struct Item {
    index: usize,
    docs: Vec<String>,
    is_kani: bool,
}

impl HeaderParser {
    pub fn new() -> Result<Self> {
        Ok(Self {
            proof_attribute: Regex::new(r"^\s*#\[kani::proof(?:_for_contract\([^)]*\))?\]")?,
            attribute: Regex::new(r"^\s*#\[")?,
            function: Regex::new(FUNCTION)?,
            fuzz_target: Regex::new(r"(?m)^\s*(?:libfuzzer_sys::)?fuzz_target!")?,
            bounds: Regex::new(r"\bBounds:\s*(?P<bounds>.+)$")?,
            plan_id: Regex::new(r"^(?P<id>[KVP]-\d{2,})\b")?,
            directive: Regex::new(r"\b(?:Guards?|Mutants?):")?,
            guards: Regex::new(r"^Guards: (?P<path>[A-Za-z_]\w*(?:::[A-Za-z_]\w*)+)$")?,
            mutant: Regex::new(
                r"^Mutant: (?P<file>[^\s:`]+\.rs): `(?P<old>[^`]+)` -> `(?P<new>[^`]*)`$",
            )?,
        })
    }

    pub fn is_fuzz_target(&self, source: &Source) -> bool {
        self.fuzz_target.is_match(&source.code)
    }

    /// The proofs of one file, and every header that is not on a proof.
    pub fn proofs_in(&self, path: &str, source: &Source) -> (Vec<Proof>, Vec<Misplaced>) {
        let mut proofs = Vec::new();
        let mut misplaced = Vec::new();
        let lines: Vec<&str> = source.raw.split('\n').collect();
        let text: Vec<&str> = source.text.split('\n').collect();
        let code: Vec<&str> = source.code.split('\n').collect();
        let module_docs: Vec<String> = lines
            .iter()
            .filter_map(|line| line.trim_start().strip_prefix("//!"))
            .map(|doc| doc.trim().to_owned())
            .collect();
        if let Some(plan_id) = self.plan_id(&module_docs) {
            if self.is_fuzz_target(source) {
                let name = Path::new(path).file_stem().unwrap_or_default();
                proofs.push(self.proof(path, 0, &name.to_string_lossy(), &module_docs, false));
            } else {
                misplaced.push(Misplaced {
                    path: path.to_owned(),
                    line: None,
                    message: format!("{plan_id} is claimed in `//!` docs, put it on the test"),
                });
            }
        }
        let mut index = 0;
        while index < lines.len() {
            let item = self.item(&lines, &text, &code, index);
            let line = item.index + 1;
            let plan_id = self.plan_id(&item.docs);
            let function = lines
                .get(item.index)
                .and_then(|line| self.function.captures(line))
                .and_then(|found| found.name("name"));
            let misplaced_message = match (function, plan_id) {
                (Some(name), plan_id) if item.is_kani || plan_id.is_some() => {
                    proofs.push(self.proof(path, line, name.as_str(), &item.docs, item.is_kani));
                    None
                }
                _ if item.docs.iter().any(|doc| self.directive.is_match(doc)) => {
                    Some("proof header without a plan id on a function".to_owned())
                }
                (_, Some(plan_id)) => Some(format!(
                    "{plan_id} is claimed on an item that is no function"
                )),
                _ => None,
            };
            misplaced.extend(misplaced_message.map(|message| Misplaced {
                path: path.to_owned(),
                line: Some(line),
                message,
            }));
            index = line;
        }
        (proofs, misplaced)
    }

    fn plan_id(&self, docs: &[String]) -> Option<String> {
        let mut previous = "";
        for line in docs {
            let found = self
                .plan_id
                .captures(line)
                .and_then(|found| found.name("id"));
            if let (true, Some(id)) = (previous.is_empty(), found) {
                return Some(id.as_str().to_owned());
            }
            previous = line;
        }
        None
    }

    fn proof(&self, path: &str, line: usize, name: &str, docs: &[String], is_kani: bool) -> Proof {
        let (directives, prose): (Vec<&String>, Vec<&String>) =
            docs.iter().partition(|doc| self.directive.is_match(doc));
        let prose = prose.into_iter().cloned().collect::<Vec<_>>().join(" ");
        let mut proof = Proof {
            path: path.to_owned(),
            line,
            name: name.to_owned(),
            plan_id: self.plan_id(docs),
            bounds: self
                .bounds
                .captures(&prose)
                .and_then(|found| found.name("bounds"))
                .map(|bounds| bounds.as_str().trim().to_owned()),
            guards: Vec::new(),
            mutants: Vec::new(),
            malformed: Vec::new(),
            is_kani,
        };
        for directive in directives {
            if let Some(found) = self.guards.captures(directive) {
                proof.guards.extend(group(&found, "path"));
            } else if let Some(found) = self.mutant.captures(directive) {
                proof.mutants.push(Mutant {
                    file: group(&found, "file").unwrap_or_default(),
                    old: group(&found, "old").unwrap_or_default(),
                    new: group(&found, "new").unwrap_or_default(),
                });
            } else {
                proof.malformed.push(directive.clone());
            }
        }
        proof
    }

    /// Reads the docs and attributes from `index` on and the line of the item below them.
    fn item(&self, lines: &[&str], text: &[&str], code: &[&str], mut index: usize) -> Item {
        let mut docs = Vec::new();
        let mut is_kani = false;
        while let (Some(line), Some(text), Some(code_line)) =
            (lines.get(index), text.get(index), code.get(index))
        {
            if self.attribute.is_match(code_line) {
                is_kani = is_kani || self.proof_attribute.is_match(code_line);
                index = attribute_end(code, index);
                continue;
            }
            if !text.trim().is_empty() {
                break;
            }
            docs.extend(outer_doc(line));
            index += 1;
        }
        Item {
            index,
            docs,
            is_kani,
        }
    }
}

fn group(found: &regex::Captures<'_>, name: &str) -> Option<String> {
    found.name(name).map(|value| value.as_str().to_owned())
}

fn outer_doc(line: &str) -> Option<String> {
    let doc = line.trim_start().strip_prefix("///")?;
    (!doc.starts_with('/')).then(|| doc.trim().to_owned())
}

fn attribute_end(code: &[&str], index: usize) -> usize {
    let mut opened = 0;
    let mut closed = 0;
    for (cursor, line) in code.iter().enumerate().skip(index) {
        opened += line.matches('[').count();
        closed += line.matches(']').count();
        if closed >= opened {
            return cursor + 1;
        }
    }
    code.len()
}
