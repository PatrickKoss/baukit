//! Merge order and split rule for trace files from several processes.
//!
//! Lines sort by `seq`, then `clock`, then `node`, then source file and line
//! number. A database event's `seq` comes from `baukit_trace_seq` and is
//! unique, so database events follow the order PostgreSQL committed them. A
//! local event repeats the `seq` of the last database event its process wrote
//! and sorts after it by its Lamport `clock`. Two local events with equal `seq`
//! and `clock` come from different processes and are concurrent; `node` and
//! the file position only make the order stable.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde_json::Value;

/// One trace line with the fields the merge reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraceLine {
    pub seq: u64,
    pub clock: u64,
    pub node: String,
    pub source: PathBuf,
    pub number: usize,
    pub model: String,
    pub args: serde_json::Map<String, Value>,
    pub text: String,
}

impl TraceLine {
    fn parse(source: &Path, number: usize, text: &str) -> Result<Self> {
        let at = || format!("{}:{number}", source.display());
        let value: Value = serde_json::from_str(text).with_context(at)?;
        let field = |name: &str| {
            value
                .get(name)
                .with_context(|| format!("{}: no {name}", at()))
        };
        let unsigned = |name: &str| {
            field(name)?
                .as_u64()
                .with_context(|| format!("{}: {name} is not an unsigned integer", at()))
        };
        let text_field = |name: &str| {
            field(name)?
                .as_str()
                .map(str::to_owned)
                .with_context(|| format!("{}: {name} is not a string", at()))
        };
        let args = field("args")?
            .as_object()
            .cloned()
            .with_context(|| format!("{}: args is not an object", at()))?;
        Ok(Self {
            seq: unsigned("seq")?,
            clock: unsigned("clock")?,
            node: text_field("node")?,
            model: text_field("model")?,
            source: source.to_path_buf(),
            number,
            args,
            text: text.to_owned(),
        })
    }

    /// The event name, when the line has one.
    pub(super) fn event(&self) -> Option<String> {
        let value: Value = serde_json::from_str(&self.text).ok()?;
        value.get("event")?.as_str().map(str::to_owned)
    }

    fn order(&self) -> (u64, u64, &str, &Path, usize) {
        (self.seq, self.clock, &self.node, &self.source, self.number)
    }
}

/// Reads every `*.ndjson` file under `dir`, except under `skip`, and returns
/// each model's lines in merge order.
///
/// # Errors
/// Returns an error when a file cannot be read or a line lacks a field the
/// merge needs.
pub fn merge_dir(dir: &Path, skip: &Path) -> Result<BTreeMap<String, Vec<TraceLine>>> {
    let mut files = Vec::new();
    find_traces(dir, skip, &mut files)?;
    files.sort();
    let mut models: BTreeMap<String, Vec<TraceLine>> = BTreeMap::new();
    for line in read_lines(&files)? {
        models.entry(line.model.clone()).or_default().push(line);
    }
    for lines in models.values_mut() {
        lines.sort_by(|left, right| left.order().cmp(&right.order()));
    }
    Ok(models)
}

/// The lines of one trace file, or of every trace file directly in a directory, in merge order.
pub(super) fn merge_unit(unit: &Path) -> Result<Vec<TraceLine>> {
    let mut files = vec![unit.to_path_buf()];
    if unit.is_dir() {
        files.clear();
        find_traces(unit, Path::new(""), &mut files)?;
        files.retain(|file| file.parent() == Some(unit));
    }
    let mut lines = read_lines(&files)?;
    lines.sort_by(|left, right| left.order().cmp(&right.order()));
    Ok(lines)
}

fn read_lines(files: &[PathBuf]) -> Result<Vec<TraceLine>> {
    let mut lines = Vec::new();
    for file in files {
        let text = fs::read_to_string(file).with_context(|| format!("read {}", file.display()))?;
        for (index, row) in text.lines().enumerate() {
            if !row.trim().is_empty() {
                lines.push(TraceLine::parse(file, index + 1, row)?);
            }
        }
    }
    Ok(lines)
}

pub(super) fn find_traces(dir: &Path, skip: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    let entries = fs::read_dir(dir).with_context(|| format!("read {}", dir.display()))?;
    for entry in entries {
        let path = entry?.path();
        if path == skip {
            continue;
        }
        if path.is_dir() {
            find_traces(&path, skip, files)?;
        } else if path
            .extension()
            .is_some_and(|extension| extension == "ndjson")
        {
            files.push(path);
        }
    }
    Ok(())
}

/// How `<Model>Trace.project` splits a model: by `args[key]`, then, when a
/// view key is given, by `args[view]` inside each entity. A line without the
/// view key belongs to every view of its entity, so each view's part holds the
/// entity's shared lines plus its own (SyncPull: an owner's writes plus one
/// device's pulls).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Projection {
    pub key: String,
    pub view: Option<String>,
}

impl Projection {
    /// Reads `KEY [VIEW]` from a `.project` file's text. `None` when empty.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let mut words = text.split_whitespace();
        let key = words.next()?.to_owned();
        Some(Self {
            key,
            view: words.next().map(str::to_owned),
        })
    }
}

/// Splits one model's merged lines by its projection, keeping merge order.
/// The part name is the entity value with every character outside
/// `[A-Za-z0-9-]` turned into `-`, followed by `.<view>` for a view part;
/// lines without the key go to `no-<key>`. Without a projection the model is
/// one part, `all`.
#[must_use]
pub fn split(
    lines: &[TraceLine],
    projection: Option<&Projection>,
) -> BTreeMap<String, Vec<TraceLine>> {
    let Some(projection) = projection else {
        return BTreeMap::from([("all".to_owned(), lines.to_vec())]);
    };
    let mut entities: BTreeMap<String, Vec<TraceLine>> = BTreeMap::new();
    for line in lines {
        let name = line
            .args
            .get(&projection.key)
            .map_or_else(|| format!("no-{}", projection.key), part_name);
        entities.entry(name).or_default().push(line.clone());
    }
    let Some(view) = projection.view.as_deref() else {
        return entities;
    };
    entities
        .into_iter()
        .flat_map(|(entity, lines)| split_views(&entity, &lines, view))
        .collect()
}

fn split_views(entity: &str, lines: &[TraceLine], view: &str) -> Vec<(String, Vec<TraceLine>)> {
    let mut views: Vec<String> = Vec::new();
    for value in lines.iter().filter_map(|line| line.args.get(view)) {
        let name = part_name(value);
        if !views.contains(&name) {
            views.push(name);
        }
    }
    if views.is_empty() {
        return vec![(entity.to_owned(), lines.to_vec())];
    }
    views
        .into_iter()
        .map(|name| {
            let part = lines
                .iter()
                .filter(|line| {
                    line.args
                        .get(view)
                        .is_none_or(|value| part_name(value) == name)
                })
                .cloned()
                .collect();
            (format!("{entity}.{name}"), part)
        })
        .collect()
}

fn part_name(value: &Value) -> String {
    let raw = value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned);
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect()
}
