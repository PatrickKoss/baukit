//! Runbook markdown: the H1 alert name, the `##` sections and the fenced query blocks, with the
//! `triage id=<id> expect="<cmp>"` tags that mark a block as safe for `baukit observe` to run.

use std::collections::BTreeMap;

/// Sections every runbook has, in order.
pub const REQUIRED_SECTIONS: &[&str] = &["Meaning", "Impact", "First checks", "Fix", "Escalation"];

/// Placeholders a triage block may contain; `baukit observe` fills them from the alert labels.
pub const ALLOWED_PLACEHOLDERS: &[&str] = &["service", "environment", "namespace", "window"];

const TRIAGE_TAG: &str = "triage";
const FENCE: &str = "```";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Runbook {
    pub title: Option<String>,
    pub sections: Vec<String>,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub language: String,
    /// 1-based line of the opening fence.
    pub line: usize,
    pub body: String,
    pub triage: Option<TriageTag>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriageTag {
    pub id: Option<String>,
    pub expect: Option<String>,
}

impl Runbook {
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let mut runbook = Self {
            title: None,
            sections: Vec::new(),
            blocks: Vec::new(),
        };
        let mut open: Option<Block> = None;
        for (index, line) in text.lines().enumerate() {
            if let Some(mut block) = open.take() {
                if line.trim_start().starts_with(FENCE) {
                    runbook.blocks.push(block);
                } else {
                    block.body.push_str(line);
                    block.body.push('\n');
                    open = Some(block);
                }
                continue;
            }
            if let Some(info) = line.trim_start().strip_prefix(FENCE) {
                open = Some(open_block(info, index + 1));
            } else if let Some(section) = line.strip_prefix("## ") {
                runbook.sections.push(section.trim().to_owned());
            } else if let Some(title) = line.strip_prefix("# ")
                && runbook.title.is_none()
            {
                runbook.title = Some(title.trim().to_owned());
            }
        }
        runbook
    }

    /// Blocks tagged `triage`.
    pub fn triage_blocks(&self) -> impl Iterator<Item = &Block> {
        self.blocks.iter().filter(|block| block.triage.is_some())
    }
}

impl Block {
    #[must_use]
    pub fn id(&self) -> Option<&str> {
        self.triage.as_ref().and_then(|tag| tag.id.as_deref())
    }

    #[must_use]
    pub fn expect(&self) -> Option<&str> {
        self.triage.as_ref().and_then(|tag| tag.expect.as_deref())
    }
}

fn open_block(info: &str, line: usize) -> Block {
    let words = info_words(info);
    let mut words = words.iter();
    let language = words.next().cloned().unwrap_or_default();
    let mut triage = None;
    let mut attributes = BTreeMap::new();
    for word in words {
        if word == TRIAGE_TAG {
            triage = Some(());
        } else if let Some((key, value)) = word.split_once('=') {
            attributes.insert(key.to_owned(), value.to_owned());
        }
    }
    Block {
        language,
        line,
        body: String::new(),
        triage: triage.map(|()| TriageTag {
            id: attributes.remove("id"),
            expect: attributes.remove("expect"),
        }),
    }
}

/// Splits a fence info string on spaces, keeping `"..."` together and dropping the quotes.
fn info_words(info: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for character in info.trim().chars() {
        match character {
            '"' => quoted = !quoted,
            ' ' | '\t' if !quoted => {
                if !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
            }
            other => current.push(other),
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// Each `<name>` in `text`, in order of appearance.
#[must_use]
pub fn placeholders(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        let after = rest.get(start + 1..).unwrap_or_default();
        let Some(end) = after.find('>') else { break };
        let name = after.get(..end).unwrap_or_default();
        if !name.is_empty()
            && name
                .chars()
                .all(|character| character.is_ascii_lowercase() || character == '_')
        {
            found.push(name.to_owned());
        }
        rest = after;
    }
    found
}

/// `text` with each `<name>` replaced by its value; names without a value stay as they are.
#[must_use]
pub fn fill(text: &str, values: &BTreeMap<String, String>) -> String {
    values
        .iter()
        .fold(text.to_owned(), |filled, (name, value)| {
            filled.replace(&format!("<{name}>"), value)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUNBOOK: &str = "# BaukitX\n\n## Meaning\n\ntext\n\n## First checks\n\n\
        ```promql triage id=retry-rate expect=\"> 1\"\nrate(x{service=\"<service>\"}[<window>])\n```\n\n\
        ```logql\n{service=\"a\"}\n```\n";

    #[test]
    fn observe_runbook_reads_title_sections_and_tags() {
        let runbook = Runbook::parse(RUNBOOK);
        assert_eq!(runbook.title.as_deref(), Some("BaukitX"));
        assert_eq!(runbook.sections, ["Meaning", "First checks"]);
        assert_eq!(runbook.blocks.len(), 2);
        let tagged: Vec<_> = runbook.triage_blocks().collect();
        assert_eq!(tagged.len(), 1);
        assert_eq!(tagged[0].id(), Some("retry-rate"));
        assert_eq!(tagged[0].expect(), Some("> 1"));
        assert_eq!(tagged[0].line, 9);
        assert_eq!(runbook.blocks[1].triage, None);
    }

    #[test]
    fn observe_runbook_fills_placeholders() {
        let body = "rate(x{service=\"<service>\"}[<window>]) <Foo>";
        assert_eq!(placeholders(body), ["service", "window"]);
        let values = BTreeMap::from([
            ("service".to_owned(), "api".to_owned()),
            ("window".to_owned(), "5m".to_owned()),
        ]);
        assert_eq!(fill(body, &values), "rate(x{service=\"api\"}[5m]) <Foo>");
    }
}
