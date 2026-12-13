//! The SOPS file as text: finds the Secret with the root keys and changes it without touching the
//! rest of the file.

use std::{fmt, ops::Range};

use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_yaml_ng::Value;

use crate::security_txt::CivilDate;

pub(super) const ROOT_KEY_LENGTH: usize = 32;
pub(super) const UNKNOWN_DATE: &str = "unknown";
const SECRET_SUFFIX: &str = "-data-keys";
const CURRENT: &str = "current";
const PREVIOUS: &str = "previous";
const CURRENT_CREATED: &str = "baukit.dev/root-key-created";
const PREVIOUS_CREATED: &str = "baukit.dev/previous-root-key-created";
const DOCUMENT_SEPARATOR: &str = "---";
const SELECTORS: [&str; 4] = [
    "encrypted_regex",
    "encrypted_suffix",
    "unencrypted_regex",
    "unencrypted_suffix",
];
const WRITTEN_BY_SOPS: [&str; 4] = ["age", "lastmodified", "mac", "version"];

/// Decrypted text. Its `Debug` output hides the contents.
pub(super) struct Plaintext(String);

impl Plaintext {
    pub(super) const fn new(text: String) -> Self {
        Self(text)
    }

    pub(super) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Plaintext {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Plaintext([redacted])")
    }
}

/// For whom SOPS encrypted a file, and which values.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct EncryptionRules {
    pub(super) recipients: Vec<String>,
    pub(super) selector: Option<(String, String)>,
}

impl EncryptionRules {
    /// Reads the metadata that SOPS keeps in the file. `None` when the file is not encrypted.
    pub(super) fn read(text: &str) -> Result<Option<Self>> {
        let documents = documents(text)?;
        let Some(metadata) = documents.iter().find_map(|document| document.get("sops")) else {
            return Ok(None);
        };
        let metadata = metadata
            .as_mapping()
            .context("the `sops` metadata is not a mapping")?;
        let mut selector = None;
        for (name, value) in metadata {
            let name = name.as_str().unwrap_or_default();
            if WRITTEN_BY_SOPS.contains(&name) || is_empty(value) {
                continue;
            }
            match value.as_str() {
                Some(value) if SELECTORS.contains(&name) && selector.is_none() => {
                    selector = Some((name.to_owned(), value.to_owned()));
                }
                _ => bail!("the file uses the SOPS setting `{name}`, which baukit cannot keep"),
            }
        }
        let recipients = metadata
            .get("age")
            .and_then(Value::as_sequence)
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.get("recipient")?.as_str().map(str::to_owned))
            .collect::<Vec<_>>();
        ensure!(!recipients.is_empty(), "the file has no age recipient");
        Ok(Some(Self {
            recipients,
            selector,
        }))
    }
}

fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Sequence(items) => items.is_empty(),
        Value::String(text) => text.is_empty(),
        Value::Number(number) => number.as_u64() == Some(0),
        Value::Bool(set) => !set,
        Value::Mapping(entries) => entries.is_empty(),
        Value::Tagged(_) => false,
    }
}

/// The Secret that holds the root keys, encrypted or not.
pub(super) struct RootKeys {
    pub(super) secret_name: String,
    pub(super) current: String,
    pub(super) previous: String,
    pub(super) current_created: Option<String>,
    pub(super) previous_created: Option<String>,
    document: usize,
}

impl RootKeys {
    /// # Errors
    ///
    /// Fails when the file does not hold exactly one Secret whose name ends in `-data-keys`, with
    /// both keys under `stringData`.
    pub(super) fn find(text: &str) -> Result<Self> {
        let documents = documents(text)?;
        let mut found = documents
            .iter()
            .enumerate()
            .filter_map(|(index, document)| {
                let name = document.get("metadata")?.get("name")?.as_str()?;
                let is_secret = document.get("kind")?.as_str()? == "Secret";
                (is_secret && name.ends_with(SECRET_SUFFIX)).then_some((index, name, document))
            });
        let (Some((index, name, document)), None) = (found.next(), found.next()) else {
            bail!("the file must hold one Secret whose name ends in `{SECRET_SUFFIX}`");
        };
        let key = |field: &str| {
            let value = document.get("stringData").and_then(|data| data.get(field));
            value
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| anyhow!("Secret {name} has no text `{field}` under `stringData`"))
        };
        let annotation = |field: &str| {
            let annotations = document.get("metadata")?.get("annotations")?;
            annotations.get(field)?.as_str().map(str::to_owned)
        };
        Ok(Self {
            secret_name: name.to_owned(),
            current: key(CURRENT)?,
            previous: key(PREVIOUS)?,
            current_created: annotation(CURRENT_CREATED),
            previous_created: annotation(PREVIOUS_CREATED),
            document: index,
        })
    }

    pub(super) fn holds_previous(&self) -> bool {
        self.current.trim() != self.previous.trim()
    }

    pub(super) fn current_is_a_root_key(&self) -> bool {
        STANDARD
            .decode(self.current.trim())
            .is_ok_and(|key| key.len() == ROOT_KEY_LENGTH)
    }

    /// The decrypted file with `new_key` as the current root key and the current one as the previous.
    pub(super) fn replaced(
        &self,
        text: &Plaintext,
        new_key: &Plaintext,
        today: CivilDate,
    ) -> Result<Plaintext> {
        let created = self.current_created.as_deref().unwrap_or(UNKNOWN_DATE);
        let today = today.to_string();
        let changes: [(&[&str], &str); 4] = [
            (&["stringData", CURRENT], new_key.expose()),
            (&["stringData", PREVIOUS], self.current.trim()),
            (&["metadata", "annotations", CURRENT_CREATED], &today),
            (&["metadata", "annotations", PREVIOUS_CREATED], created),
        ];
        let mut segments = segments(text.expose());
        let mut expected = documents(text.expose())?;
        let (Some(lines), Some(document)) = (
            segments.get_mut(self.document),
            expected.get_mut(self.document),
        ) else {
            bail!("the file changed while baukit read it");
        };
        for (path, value) in changes {
            set_line(lines, path, value)?;
            set_value(document, path, value)?;
        }
        let edited = segments
            .iter()
            .map(|lines| lines.join("\n"))
            .collect::<Vec<_>>()
            .join(&format!("\n{DOCUMENT_SEPARATOR}\n"));
        let edited = Plaintext::new(format!("{}\n", edited.trim_end_matches('\n')));
        ensure!(
            documents(edited.expose()).is_ok_and(|documents| documents == expected),
            "baukit cannot edit the layout of Secret {}; write its values as plain `key: value` lines",
            self.secret_name
        );
        Ok(edited)
    }
}

/// Whether two files hold the same values, whatever their quotes and indentation.
pub(super) fn same_values(left: &Plaintext, right: &Plaintext) -> Result<bool> {
    Ok(documents(left.expose())? == documents(right.expose())?)
}

fn segments(text: &str) -> Vec<Vec<String>> {
    let mut segments = vec![Vec::new()];
    for line in text.lines() {
        if line.trim_end() == DOCUMENT_SEPARATOR {
            segments.push(Vec::new());
        } else if let Some(segment) = segments.last_mut() {
            segment.push(line.to_owned());
        }
    }
    segments
}

fn documents(text: &str) -> Result<Vec<Value>> {
    segments(text)
        .iter()
        .map(|lines| {
            // The parser quotes the value it rejects, which may be a secret.
            serde_yaml_ng::from_str(&lines.join("\n")).map_err(|_| anyhow!("the file is not YAML"))
        })
        .collect()
}

fn set_value(document: &mut Value, path: &[&str], value: &str) -> Result<()> {
    let mut node = document;
    for key in path {
        if node.is_null() {
            *node = Value::Mapping(serde_yaml_ng::Mapping::new());
        }
        node = node
            .as_mapping_mut()
            .with_context(|| format!("the parent of `{key}` is not a mapping"))?
            .entry(Value::from(*key))
            .or_insert(Value::Null);
    }
    *node = Value::from(value);
    Ok(())
}

/// Replaces the block at `path`, or adds it with every missing parent.
fn set_line(lines: &mut Vec<String>, path: &[&str], value: &str) -> Result<()> {
    let mut within = 0..lines.len();
    let mut indent = 0;
    for (depth, key) in path.iter().enumerate() {
        if depth > 0 {
            indent = child_indent(lines, &within).unwrap_or(indent + 4);
        }
        let is_last = depth + 1 == path.len();
        let line = if is_last {
            format!("{:indent$}{key}: \"{value}\"", "")
        } else {
            format!("{:indent$}{key}:", "")
        };
        match find_block(lines, &within, indent, key) {
            Some(block) if is_last => {
                lines.splice(block, [line]);
            }
            Some(block) => within = block.start + 1..block.end,
            None => {
                let at = within.start;
                ensure!(at <= lines.len(), "the file changed while baukit read it");
                lines.insert(at, line);
                within = at + 1..at + 1;
            }
        }
    }
    Ok(())
}

fn indent_of(line: &str) -> Option<usize> {
    let content = line.trim_start();
    (!content.is_empty() && !content.starts_with('#')).then(|| line.len() - content.len())
}

fn child_indent(lines: &[String], within: &Range<usize>) -> Option<usize> {
    lines
        .get(within.clone())?
        .iter()
        .find_map(|line| indent_of(line))
}

/// The lines of `key` at `indent`: its own and every deeper one that follows, without the comments
/// and blank lines after them.
fn find_block(
    lines: &[String],
    within: &Range<usize>,
    indent: usize,
    key: &str,
) -> Option<Range<usize>> {
    let names_key = |line: &String| {
        let name = line.trim_start().split(':').next().unwrap_or_default();
        indent_of(line) == Some(indent) && name.trim_matches(['"', '\'']) == key
    };
    let scope = lines.get(within.clone())?;
    let start = scope.iter().position(names_key)?;
    let deeper = scope
        .iter()
        .skip(start + 1)
        .take_while(|line| indent_of(line).is_none_or(|found| found > indent))
        .collect::<Vec<_>>();
    let length = deeper
        .iter()
        .rposition(|line| indent_of(line).is_some())
        .map_or(0, |last| last + 1);
    Some(within.start + start..within.start + start + 1 + length)
}
