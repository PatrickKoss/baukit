//! Finds the actions of a main spec's `Next` that its trace spec neither maps nor excuses.

use std::collections::{BTreeMap, BTreeSet};

const NEXT: &str = "Next";
const EVENT_CALL: &str = "IsEvent(";
const NOT_OBSERVED: &str = "trace: not observed (";
const COMMENT: &str = "\\*";
const BLOCK_START: &str = "(*";
const BLOCK_END: &str = "*)";
const BINDERS: [&str; 3] = ["\\in", "UNCHANGED", "\\notin"];

/// One operator definition of a TLA+ module.
struct Definition {
    line: usize,
    body: String,
    /// The `\*` comment lines directly above the definition.
    comment: String,
}

/// `(line, action)` for each action of `main`'s `Next` that no `IsEvent` definition of `trace`
/// reaches and that carries no `\* trace: not observed (reason)` comment.
///
/// An action is mapped when a definition of the trace spec that calls `IsEvent(` names it, or
/// when it is an alias whose own body primes nothing and every action it names is mapped, such as
/// `Release(s) == Complete(s) \/ Fail(s) \/ Cancel(s)`. An action is a definition whose body
/// primes a variable or names another action.
pub fn unmapped(main: &str, trace: &str) -> Vec<(usize, String)> {
    let definitions = definitions(main);
    let Some(next) = definitions.get(NEXT) else {
        return Vec::new();
    };
    let mapped = mapped_names(trace);
    let actions = actions(&definitions);
    let mut unmapped = Vec::new();
    let mut listed = BTreeSet::new();
    for name in operator_names(&next.body) {
        if !actions.contains(name.as_str()) || !listed.insert(name.clone()) {
            continue;
        }
        let Some(definition) = definitions.get(&name) else {
            continue;
        };
        if is_mapped(&name, &definitions, &actions, &mapped, &mut BTreeSet::new())
            || is_excused(&definition.comment)
        {
            continue;
        }
        unmapped.push((definition.line, name));
    }
    unmapped
}

fn is_excused(comment: &str) -> bool {
    comment.match_indices(NOT_OBSERVED).any(|(start, _)| {
        comment
            .get(start + NOT_OBSERVED.len()..)
            .and_then(|rest| rest.split(')').next())
            .is_some_and(|reason| !reason.trim().is_empty())
    })
}

fn is_mapped(
    name: &str,
    definitions: &BTreeMap<String, Definition>,
    actions: &BTreeSet<&str>,
    mapped: &BTreeSet<String>,
    seen: &mut BTreeSet<String>,
) -> bool {
    if mapped.contains(name) {
        return true;
    }
    let Some((name, definition)) = definitions.get_key_value(name) else {
        return false;
    };
    if definition.body.contains('\'') || !seen.insert(name.clone()) {
        return false;
    }
    let inner: Vec<String> = operator_names(&definition.body)
        .into_iter()
        .filter(|inner| actions.contains(inner.as_str()))
        .collect();
    !inner.is_empty()
        && inner
            .iter()
            .all(|inner| is_mapped(inner, definitions, actions, mapped, seen))
}

/// Names referenced by the definitions of `trace` that call `IsEvent(`.
fn mapped_names(trace: &str) -> BTreeSet<String> {
    definitions(trace)
        .values()
        .filter(|definition| definition.body.contains(EVENT_CALL))
        .flat_map(|definition| operator_names(&definition.body))
        .collect()
}

/// Definitions whose body primes a variable, and those that name one of them.
fn actions(definitions: &BTreeMap<String, Definition>) -> BTreeSet<&str> {
    let mut actions: BTreeSet<&str> = definitions
        .iter()
        .filter(|(_, definition)| definition.body.contains('\''))
        .map(|(name, _)| name.as_str())
        .collect();
    loop {
        let grown: Vec<&str> = definitions
            .iter()
            .filter(|(name, _)| !actions.contains(name.as_str()))
            .filter(|(_, definition)| {
                operator_names(&definition.body)
                    .iter()
                    .any(|inner| actions.contains(inner.as_str()))
            })
            .map(|(name, _)| name.as_str())
            .collect();
        if grown.is_empty() {
            return actions;
        }
        actions.extend(grown);
    }
}

/// Capitalized identifiers in `body`, outside strings and except a set after `\in` or
/// the variables of `UNCHANGED`.
fn operator_names(body: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut previous = "";
    for word in words(body) {
        if !BINDERS.contains(&previous) && word.starts_with(|c: char| c.is_ascii_uppercase()) {
            names.push(word.to_owned());
        }
        previous = word;
    }
    names
}

/// Identifiers and backslash operators of `text`, with string literals left out.
fn words(text: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut in_string = false;
    let mut start: Option<usize> = None;
    for (index, character) in text.char_indices() {
        let is_word = character.is_ascii_alphanumeric() || character == '_' || character == '\\';
        if character == '"' {
            in_string = !in_string;
        }
        match (start, is_word && !in_string && character != '"') {
            (None, true) => start = Some(index),
            (Some(begin), false) => {
                words.extend(text.get(begin..index));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(begin) = start {
        words.extend(text.get(begin..));
    }
    words
}

/// The definitions of a module: a line that starts in column one with `Name ==` or
/// `Name(args) ==`, up to the next such line. Comments are left out of the body.
fn definitions(module: &str) -> BTreeMap<String, Definition> {
    let mut definitions = BTreeMap::new();
    let mut current: Option<(String, Definition)> = None;
    let mut comment = String::new();
    let mut in_block = false;
    for (index, line) in module.lines().enumerate() {
        let code = strip_comments(line, &mut in_block);
        if let Some(name) = defined_name(line) {
            if let Some((name, definition)) = current.take() {
                definitions.insert(name, definition);
            }
            current = Some((
                name.to_owned(),
                Definition {
                    line: index + 1,
                    body: code.get(name.len()..).unwrap_or_default().to_owned(),
                    comment: std::mem::take(&mut comment),
                },
            ));
            continue;
        }
        if line.starts_with(COMMENT) {
            comment.push_str(line);
            comment.push('\n');
            continue;
        }
        comment.clear();
        if let Some((_, definition)) = current.as_mut() {
            definition.body.push('\n');
            definition.body.push_str(&code);
        }
    }
    if let Some((name, definition)) = current {
        definitions.insert(name, definition);
    }
    definitions
}

fn defined_name(line: &str) -> Option<&str> {
    let end = line
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(line.len());
    let name = line.get(..end)?;
    if name.is_empty() || !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    let rest = line.get(end..)?;
    let rest = match rest.strip_prefix('(') {
        Some(arguments) => arguments.split_once(')')?.1,
        None => rest,
    };
    rest.trim_start().starts_with("==").then_some(name)
}

fn strip_comments(line: &str, in_block: &mut bool) -> String {
    let mut code = String::new();
    let mut rest = line;
    loop {
        if *in_block {
            let Some((_, after)) = rest.split_once(BLOCK_END) else {
                return code;
            };
            *in_block = false;
            rest = after;
            continue;
        }
        let block = rest.find(BLOCK_START);
        let line_comment = rest.find(COMMENT);
        match (block, line_comment) {
            (Some(block), Some(comment)) if comment < block => {
                code.push_str(rest.get(..comment).unwrap_or_default());
                return code;
            }
            (Some(block), _) => {
                code.push_str(rest.get(..block).unwrap_or_default());
                *in_block = true;
                rest = rest.get(block + BLOCK_START.len()..).unwrap_or_default();
            }
            (None, Some(comment)) => {
                code.push_str(rest.get(..comment).unwrap_or_default());
                return code;
            }
            (None, None) => {
                code.push_str(rest);
                return code;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::unmapped;

    const MAIN: &str = r"---- MODULE M ----
VARIABLES status, held
Slots == {1, 2}
Owns(s) == held[s] = 1
Claim(s) == /\ status' = s /\ UNCHANGED held
Complete(s) == /\ Owns(s) /\ status' = 0 /\ UNCHANGED held
Fail(s) == /\ status' = 2 /\ UNCHANGED held
Release(s) == Complete(s) \/ Fail(s)
\* The lease runs out with no code path that observes it.
\* trace: not observed (the store has no expiry callback)
Expire == status' = 3 /\ UNCHANGED held
Crash == status' = 4 /\ UNCHANGED held
Next ==
    \/ \E s \in Slots : Claim(s) \/ Release(s)
    \/ Expire \/ Crash
====";

    const TRACE: &str = r#"---- MODULE MTrace ----
IsClaim == IsEvent("Claim") /\ \E s \in Slots : Claim(s)
IsComplete == IsEvent("Complete") /\ \E s \in Slots : Complete(s)
IsFail == IsEvent("Fail") /\ \E s \in Slots : Fail(s)
TraceNext == IsClaim \/ IsComplete \/ Silent(Crash)
===="#;

    #[test]
    fn an_action_without_a_mapping_or_an_excuse_is_reported() {
        assert_eq!(unmapped(MAIN, TRACE), vec![(12, "Crash".to_owned())]);
    }

    #[test]
    fn an_excuse_needs_a_reason() {
        let main = MAIN.replace(
            "trace: not observed (the store has no expiry callback)",
            "trace: not observed ()",
        );
        assert_eq!(
            unmapped(&main, TRACE),
            vec![(11, "Expire".to_owned()), (12, "Crash".to_owned())]
        );
    }

    #[test]
    fn an_alias_is_mapped_only_when_every_action_it_names_is() {
        let trace = TRACE.replace("IsFail == IsEvent(\"Fail\")", "IsFail == TRUE");
        assert_eq!(
            unmapped(MAIN, &trace),
            vec![(8, "Release".to_owned()), (12, "Crash".to_owned())]
        );
    }
}
