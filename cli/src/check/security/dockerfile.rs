//! Splits Dockerfiles into instructions and their shell commands.

use std::{collections::BTreeMap, sync::LazyLock};

use regex::Regex;

pub(in crate::check) const COPY_INSTRUCTIONS: [&str; 2] = ["COPY", "ADD"];
static REFERENCE: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"\$(?:(\w+)|\{(\w+)(?::?-([^}]*))?\})"));
static HEREDOC: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r#"<<-?\s*["']?(\w+)["']?"#));

#[derive(Debug, PartialEq, Eq)]
pub(in crate::check) struct Instruction {
    /// The instruction's name in capitals.
    pub name: String,
    /// The joined lines after the name, without comments. The lines of a heredoc stay apart.
    pub arguments: String,
    /// The first line, counted from one.
    line: usize,
}

impl Instruction {
    /// The first line of the instruction or after it that holds `needle`.
    pub(in crate::check) fn line_with(&self, text: &str, needle: &str) -> usize {
        text.lines()
            .zip(1..)
            .skip(self.line.saturating_sub(1))
            .find_map(|(line, number)| line.contains(needle).then_some(number))
            .unwrap_or(self.line)
    }
}

pub(in crate::check) fn instructions(text: &str) -> Vec<Instruction> {
    let mut found = Vec::new();
    let mut lines = text.lines().zip(1..);
    while let Some((first, number)) = lines.next() {
        let first = first.trim();
        if first.is_empty() || first.starts_with('#') {
            continue;
        }
        let mut joined = String::new();
        let mut current = first;
        while let Some(part) = current.strip_suffix('\\') {
            joined.push_str(part);
            joined.push(' ');
            let next = lines
                .by_ref()
                .map(|(line, _)| line.trim())
                .find(|line| !line.is_empty() && !line.starts_with('#'));
            current = next.unwrap_or_default();
        }
        joined.push_str(current);
        for end in heredoc_ends(&joined) {
            for (line, _) in lines.by_ref() {
                if line.trim() == end {
                    break;
                }
                joined.push('\n');
                joined.push_str(line);
            }
        }
        let (name, arguments) = joined
            .split_once(char::is_whitespace)
            .unwrap_or((joined.as_str(), ""));
        found.push(Instruction {
            name: name.to_ascii_uppercase(),
            arguments: arguments.trim().to_owned(),
            line: number,
        });
    }
    found
}

fn heredoc_ends(line: &str) -> Vec<String> {
    HEREDOC.as_ref().map_or_else(
        |_| Vec::new(),
        |heredoc| {
            heredoc
                .captures_iter(line)
                .filter_map(|found| found.get(1))
                .map(|end| end.as_str().to_owned())
                .collect()
        },
    )
}

/// The `ARG` and `ENV` values of a stage.
#[derive(Debug, Default, Clone)]
pub(in crate::check) struct Variables(BTreeMap<String, String>);

impl Variables {
    /// Reads `NAME=value` pairs. A bare `NAME` takes its value from `defaults`.
    pub(in crate::check) fn define(&mut self, arguments: &str, defaults: &Self) {
        for word in words(&self.expand(arguments)) {
            match word.split_once('=') {
                Some((name, value)) => self.0.insert(name.to_owned(), value.to_owned()),
                None => defaults
                    .0
                    .get(&word)
                    .and_then(|value| self.0.insert(word, value.clone())),
            };
        }
    }

    /// Replaces each reference to a known variable and leaves the others as they are.
    pub(in crate::check) fn expand(&self, text: &str) -> String {
        let Ok(reference) = REFERENCE.as_ref() else {
            return text.to_owned();
        };
        reference
            .replace_all(text, |found: &regex::Captures<'_>| {
                let group = |index| found.get(index).map(|group| group.as_str());
                group(1)
                    .or_else(|| group(2))
                    .and_then(|name| self.0.get(name).map(String::as_str))
                    .or_else(|| group(3))
                    .or_else(|| group(0))
                    .unwrap_or_default()
                    .to_owned()
            })
            .into_owned()
    }
}

/// The words of an instruction in its JSON or its shell form.
pub(in crate::check) fn words(arguments: &str) -> Vec<String> {
    commands(arguments).into_iter().flatten().collect()
}

/// The commands of a `RUN` instruction, each as its words without quotes.
pub(in crate::check) fn commands(arguments: &str) -> Vec<Vec<String>> {
    if let Ok(words) = serde_json::from_str::<Vec<String>>(arguments) {
        return vec![words];
    }
    let mut commands = vec![Vec::new()];
    let mut word: Option<String> = None;
    let mut characters = arguments.chars();
    while let Some(character) = characters.next() {
        match character {
            '\'' | '"' => {
                let quoted = characters.by_ref().take_while(|next| *next != character);
                word.get_or_insert_default().extend(quoted);
            }
            '\\' => word.get_or_insert_default().extend(characters.next()),
            _ if character.is_whitespace() || ";&|()".contains(character) => {
                if let (Some(word), Some(command)) = (word.take(), commands.last_mut()) {
                    command.push(word);
                }
                if character == '\n' || !character.is_whitespace() {
                    commands.push(Vec::new());
                }
            }
            _ => word.get_or_insert_default().push(character),
        }
    }
    if let (Some(word), Some(command)) = (word, commands.last_mut()) {
        command.push(word);
    }
    commands.retain(|command| !command.is_empty());
    commands
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instructions_join_continued_lines_and_skip_comments() {
        let found = instructions(
            "# syntax\nfrom a AS b\nRUN x \\\n  # why\n\n  y\nRUN <<EOF\none\ntwo\nEOF\nCMD z\n",
        );
        let shown: Vec<(&str, &str, usize)> = found
            .iter()
            .map(|found| (found.name.as_str(), found.arguments.as_str(), found.line))
            .collect();
        assert_eq!(
            shown,
            [
                ("FROM", "a AS b", 2),
                ("RUN", "x  y", 3),
                ("RUN", "<<EOF\none\ntwo", 7),
                ("CMD", "z", 11),
            ]
        );
    }

    #[test]
    fn commands_split_at_operators_outside_quotes() {
        assert_eq!(
            commands("cd a && 'b' \"c; d\" | (e)"),
            [vec!["cd", "a"], vec!["b", "c; d"], vec!["e"]]
        );
        assert_eq!(commands("[\"a\", \"b c\"]"), [["a", "b c"]]);
    }

    #[test]
    fn variables_take_defaults_and_keep_unknown_references() {
        let mut defaults = Variables::default();
        defaults.define("DIR=backend", &Variables::default());
        let mut stage = Variables::default();
        stage.define("DIR", &defaults);
        stage.define("OUT=\"$DIR/out\"", &defaults);
        assert_eq!(
            stage.expand("${OUT} ${NONE:-x} $NONE"),
            "backend/out x $NONE"
        );
    }
}
