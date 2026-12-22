use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Component, Path, PathBuf};

use anyhow::Result;
use serde::Deserialize;

use super::{CheckContext, Finding, Rule, exceptions::Section, relative, walk};
use crate::doctor_layout::module_directory;

mod actions;
mod emissions;

use emissions::{Argument, Emission};

const NAME: &str = "model-traces";
const MODELS_DIR: &str = "models";
const EMIT_MACRO: &str = "trace_event!";
const EMIT_RECORD: &str = "TraceRecord::new(";
const EMIT_PROTOCOL: &str = "protocol_event!";
const TRACE_RUN: &str = "TraceRun::new(";
const EVENT_CALL: &str = "IsEvent(\"";
const TS_PACKAGE: &str = "@baukit/trace-validation";
const TS_EMIT: &str = ".emit(";
const TS_TRACE_RUN: &str = "new TraceRun(";
const TS_EXTENSIONS: [&str; 2] = ["ts", "tsx"];

/// A model or an event without a line in the traces of a test run. `baukit models coverage` runs it.
pub const TRACE_COVERAGE: &str = "trace-coverage";

/// `[models]` in `baukit-check.toml`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ModelsSection {}

impl Section for ModelsSection {
    const CHECK: &'static str = MODELS_DIR;
    const RULES: &'static [&'static str] = &[TRACE_COVERAGE];
    type Target = ModelTarget;
}

/// A whole model, or one event of its trace spec.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelTarget {
    pub model: String,
    pub event: Option<String>,
}

impl ModelTarget {
    pub fn model(name: &str) -> Self {
        Self {
            model: name.to_owned(),
            event: None,
        }
    }

    pub fn event(model: &str, event: String) -> Self {
        Self {
            model: model.to_owned(),
            event: Some(event),
        }
    }
}

impl fmt::Display for ModelTarget {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.event {
            Some(event) => write!(formatter, "`{}: {event}`", self.model),
            None => write!(formatter, "model `{}`", self.model),
        }
    }
}

/// Every model with a `models/<Name>/<Name>Trace.tla` has code that emits its events and a
/// test that writes its traces, the trace spec and the code agree on the event names, and every
/// action of the main spec's `Next` is either mapped by the trace spec or excused.
///
/// A Rust emission is a `trace_event!`, `protocol_event!` or `TraceRecord::new(` call. The rule
/// reads its model and event arguments from the tokens: a string literal, or a string constant
/// of the same file. An emitter of a model is a `.rs` file with an emission for it (or an emission
/// whose model is an expression, in a file that holds the literal `"<Name>"`), or a TypeScript
/// file that names `@baukit/trace-validation`, calls `.emit(` and holds `'<Name>'` or
/// `"<Name>"`; its test is a `*.test.ts` file of the same package that creates a `new TraceRun(`.
///
/// Both directions are checked. Every `IsEvent("X")` of the trace spec needs an emission whose
/// event is `X`; an emission whose event is an expression, such as a helper's return value,
/// covers the event names written as literals in its file, and TypeScript emitters cover their
/// literals. Every literal or constant event a Rust emission sends for the model must appear in
/// an `IsEvent` of the trace spec. Every action of `Next` in `models/<Name>/<Name>.tla` needs an
/// `IsEvent` definition of the trace spec that names it, or a `\* trace: not observed (reason)`
/// comment directly above its definition.
///
/// The trace test is a test file of an emitter's crate, or of a crate that depends on it, that
/// creates a `TraceRun` or calls a function that does (`ModelTrace::to_dir(`). A test file sits
/// under the crate's `tests/`, is a `[[test]]` target the crate declares (or a module of it),
/// or holds a test fn. A renamed event in code then fails here before TLC runs.
pub struct ModelTraces;

const TEST_ATTRIBUTES: [&str; 2] = ["#[test]", "#[tokio::test]"];

impl Rule for ModelTraces {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let specs = trace_specs(context.root)?;
        if specs.is_empty() {
            return Ok(Vec::new());
        }
        let layout = CargoLayout::read(context.root)?;
        let mut sources = rust_sources(context.root, &layout)?;
        sources.extend(typescript_sources(context.root)?);
        let tests = TraceTests {
            constructors: trace_constructors(&sources),
            layout,
        };
        let mut findings = Vec::new();
        for (model, spec) in specs {
            let Some(text) = walk::read_text(&spec)? else {
                continue;
            };
            let shown = relative(context.root, &spec);
            findings.extend(check_model(&model, &shown, &text, &sources, &tests));
            findings.extend(check_actions(context.root, &model, &text)?);
        }
        Ok(findings)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Language {
    Rust,
    TypeScript,
}

/// A source file. `crate_dir` is the nearest `Cargo.toml` (Rust) or `package.json` (TypeScript)
/// directory.
struct Source {
    path: String,
    crate_dir: Option<PathBuf>,
    in_tests: bool,
    text: String,
    language: Language,
    emissions: Vec<Emission>,
}

impl Source {
    fn names(&self, value: &str) -> bool {
        self.text.contains(&format!("\"{value}\""))
            || (self.language == Language::TypeScript && self.text.contains(&format!("'{value}'")))
    }

    fn emits(&self, model: &str) -> bool {
        match self.language {
            Language::Rust => self.emissions_of(model).next().is_some(),
            Language::TypeScript => {
                self.text.contains(TS_PACKAGE) && self.text.contains(TS_EMIT) && self.names(model)
            }
        }
    }

    /// The Rust emissions for `model`, counting one whose model is an expression when the file
    /// names `model`.
    fn emissions_of<'a>(&'a self, model: &'a str) -> impl Iterator<Item = &'a Emission> {
        let names_model = self.names(model);
        self.emissions
            .iter()
            .filter(move |emission| match &emission.model {
                Argument::Text(name) => name == model,
                Argument::Dynamic => names_model,
            })
    }

    fn emits_event(&self, model: &str, event: &str) -> bool {
        match self.language {
            Language::Rust => self
                .emissions_of(model)
                .any(|emission| match &emission.event {
                    Argument::Text(name) => name == event,
                    Argument::Dynamic => self.names(event),
                }),
            Language::TypeScript => self.names(event),
        }
    }

    fn creates_run(&self) -> bool {
        match self.language {
            Language::Rust => self.text.contains(TRACE_RUN),
            Language::TypeScript => self.text.contains(TS_TRACE_RUN),
        }
    }
}

fn trace_specs(root: &Path) -> Result<BTreeMap<String, PathBuf>> {
    let models = root.join(MODELS_DIR);
    let files = walk::files(root, |path| {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            return false;
        };
        let Some(dir) = path.parent() else {
            return false;
        };
        let model = dir.file_name().and_then(|name| name.to_str());
        dir.parent() == Some(models.as_path())
            && model.is_some_and(|model| name == format!("{model}Trace.tla"))
    })?;
    Ok(files
        .into_iter()
        .filter_map(|path| {
            let model = path.parent()?.file_name()?.to_str()?.to_owned();
            Some((model, path))
        })
        .collect())
}

fn rust_sources(root: &Path, layout: &CargoLayout) -> Result<Vec<Source>> {
    let files = walk::files(root, |path| {
        path.extension().is_some_and(|extension| extension == "rs")
    })?;
    let mut sources = Vec::new();
    for path in files {
        let Some(text) = walk::read_text(&path)? else {
            continue;
        };
        let declared = layout.test_owner(&path);
        let crate_dir = declared
            .cloned()
            .or_else(|| unit_dir(root, &path, "Cargo.toml"));
        let in_tests = declared.is_some() || is_test_file(&path, crate_dir.as_deref(), &text);
        let emissions = if [EMIT_MACRO, EMIT_RECORD, EMIT_PROTOCOL]
            .iter()
            .any(|call| text.contains(call))
        {
            emissions::read(&text).unwrap_or_default()
        } else {
            Vec::new()
        };
        sources.push(Source {
            path: relative(root, &path),
            crate_dir,
            in_tests,
            text,
            language: Language::Rust,
            emissions,
        });
    }
    Ok(sources)
}

/// TypeScript files outside `node_modules` that use the trace emitter package.
fn typescript_sources(root: &Path) -> Result<Vec<Source>> {
    let files = walk::files(root, |path| {
        path.extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| TS_EXTENSIONS.contains(&extension))
            && !path
                .components()
                .any(|part| part.as_os_str() == "node_modules")
    })?;
    let mut sources = Vec::new();
    for path in files {
        let Some(text) = walk::read_text(&path)? else {
            continue;
        };
        if !text.contains(TS_PACKAGE) {
            continue;
        }
        sources.push(Source {
            path: relative(root, &path),
            crate_dir: unit_dir(root, &path, "package.json"),
            in_tests: is_typescript_test(&path),
            text,
            language: Language::TypeScript,
            emissions: Vec::new(),
        });
    }
    Ok(sources)
}

fn is_typescript_test(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(".test.ts") || name.ends_with(".test.tsx"))
}

/// A file under the crate's `tests/`, or one that holds a test fn.
fn is_test_file(path: &Path, crate_dir: Option<&Path>, text: &str) -> bool {
    TEST_ATTRIBUTES
        .iter()
        .any(|attribute| text.contains(attribute))
        || crate_dir.is_some_and(|dir| path.starts_with(dir.join("tests")))
}

/// The tests that may write a model's traces: the crate layout and the helpers that create a
/// `TraceRun`.
struct TraceTests {
    layout: CargoLayout,
    constructors: BTreeSet<String>,
}

impl TraceTests {
    fn writes_traces(&self, source: &Source) -> bool {
        source.creates_run()
            || (source.language == Language::Rust
                && self
                    .constructors
                    .iter()
                    .any(|call| source.text.contains(call.as_str())))
    }
}

/// The `[[test]]` targets of every Cargo manifest and the crates each crate depends on.
#[derive(Default)]
struct CargoLayout {
    /// A target's file and the directory of its modules, mapped to the crate that declares it.
    test_targets: BTreeMap<PathBuf, PathBuf>,
    dependencies: BTreeMap<PathBuf, BTreeSet<PathBuf>>,
}

impl CargoLayout {
    fn read(root: &Path) -> Result<Self> {
        let manifests = walk::files(root, |path| {
            path.file_name().is_some_and(|name| name == "Cargo.toml")
        })?;
        let mut layout = Self::default();
        let mut packages = BTreeMap::new();
        let mut dependency_names = Vec::new();
        for manifest in manifests {
            let (Some(text), Some(crate_dir)) = (walk::read_text(&manifest)?, manifest.parent())
            else {
                continue;
            };
            let Ok(table) = text.parse::<toml::Table>() else {
                continue;
            };
            let crate_dir = normalize(crate_dir);
            if let Some(name) = package_name(&table) {
                packages.insert(name.to_owned(), crate_dir.clone());
            }
            for path in test_target_paths(&table) {
                let target = normalize(&crate_dir.join(path));
                if let Some(modules) = module_directory(&target) {
                    layout.test_targets.insert(modules, crate_dir.clone());
                }
                layout.test_targets.insert(target, crate_dir.clone());
            }
            dependency_names.push((crate_dir, dependencies(&table)));
        }
        for (crate_dir, names) in dependency_names {
            let dirs = names
                .iter()
                .filter_map(|name| packages.get(name))
                .cloned()
                .collect();
            layout.dependencies.insert(crate_dir, dirs);
        }
        Ok(layout)
    }

    /// The crate whose `[[test]]` target is `path`, or whose target's module directory holds it.
    fn test_owner(&self, path: &Path) -> Option<&PathBuf> {
        normalize(path)
            .ancestors()
            .find_map(|dir| self.test_targets.get(dir))
    }

    /// `test_crate` is one of `emitters` or depends on one of them.
    fn reaches(&self, test_crate: &PathBuf, emitters: &BTreeSet<&PathBuf>) -> bool {
        emitters.contains(test_crate)
            || self
                .dependencies
                .get(test_crate)
                .is_some_and(|dirs| dirs.iter().any(|dir| emitters.contains(dir)))
    }
}

fn package_name(table: &toml::Table) -> Option<&str> {
    table.get("package")?.get("name")?.as_str()
}

fn test_target_paths(table: &toml::Table) -> impl Iterator<Item = &str> {
    table
        .get("test")
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|test| test.get("path").and_then(toml::Value::as_str))
}

/// Package names of `[dependencies]` and `[dev-dependencies]`, following `package = "..."` renames.
fn dependencies(table: &toml::Table) -> Vec<String> {
    ["dependencies", "dev-dependencies"]
        .iter()
        .filter_map(|section| table.get(*section).and_then(toml::Value::as_table))
        .flatten()
        .map(|(key, value)| {
            value
                .get("package")
                .and_then(toml::Value::as_str)
                .unwrap_or(key)
                .to_owned()
        })
        .collect()
}

/// `Type::function(` (or `function(` outside an `impl`) for each Rust function that creates a
/// `TraceRun`, so a test that calls such a helper counts as writing traces.
fn trace_constructors(sources: &[Source]) -> BTreeSet<String> {
    sources
        .iter()
        .filter(|source| source.language == Language::Rust && source.creates_run())
        .flat_map(|source| constructor_calls(&source.text))
        .collect()
}

fn constructor_calls(text: &str) -> Vec<String> {
    let mut owner: Option<&str> = None;
    let mut function: Option<&str> = None;
    let mut calls = Vec::new();
    for line in text.lines() {
        if line == "}" {
            owner = None;
        }
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("impl") {
            owner = impl_type(rest).or(owner);
        }
        if let Some(name) = fn_name(trimmed) {
            function = Some(name);
        }
        let Some(name) = function.filter(|_| trimmed.contains(TRACE_RUN)) else {
            continue;
        };
        calls.push(owner.map_or_else(|| format!("{name}("), |owner| format!("{owner}::{name}(")));
    }
    calls
}

/// The type an `impl` line implements, from the text after `impl`.
fn impl_type(rest: &str) -> Option<&str> {
    let rest = match rest.strip_prefix('<') {
        Some(generics) => skip_generics(generics)?,
        None => rest.strip_prefix(char::is_whitespace)?,
    };
    let head = rest.split('{').next()?;
    let target = head.rsplit(" for ").next()?.trim();
    let path = target.split('<').next()?;
    let name = path.rsplit("::").next()?.trim();
    is_identifier(name).then_some(name)
}

/// The text after the `>` that closes generics opened just before `text`.
fn skip_generics(text: &str) -> Option<&str> {
    let mut depth = 1_usize;
    for (index, character) in text.char_indices() {
        match character {
            '<' => depth += 1,
            '>' => {
                depth -= 1;
                if depth == 0 {
                    return text.get(index + 1..);
                }
            }
            _ => {}
        }
    }
    None
}

/// The name a `fn` declaration on `line` introduces.
fn fn_name(line: &str) -> Option<&str> {
    let start = line
        .match_indices("fn ")
        .find(|(index, _)| {
            line.get(..*index)
                .is_some_and(|before| before.is_empty() || before.ends_with(' '))
        })
        .map(|(index, _)| index + "fn ".len())?;
    let rest = line.get(start..)?;
    let end = rest
        .find(|character: char| !(character.is_alphanumeric() || character == '_'))
        .unwrap_or(rest.len());
    let name = rest.get(..end)?;
    is_identifier(name).then_some(name)
}

fn is_identifier(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// `path` without `.` and with each `..` folded into its parent, without touching the disk.
fn normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(component);
                }
            }
            other => normalized.push(other),
        }
    }
    normalized
}

/// The nearest directory above `path`, inside `root`, that holds `manifest`.
fn unit_dir(root: &Path, path: &Path, manifest: &str) -> Option<PathBuf> {
    path.ancestors()
        .skip(1)
        .take_while(|dir| dir.starts_with(root))
        .find(|dir| dir.join(manifest).is_file())
        .map(normalize)
}

fn check_model(
    model: &str,
    shown: &str,
    spec: &str,
    sources: &[Source],
    tests: &TraceTests,
) -> Vec<Finding> {
    let literal = format!("\"{model}\"");
    let emitters: Vec<&Source> = sources
        .iter()
        .filter(|source| source.emits(model))
        .collect();
    if emitters.is_empty() {
        return vec![Finding::error(
            NAME,
            shown,
            format!(
                "no Rust file calls {EMIT_MACRO}, {EMIT_PROTOCOL} or {EMIT_RECORD} and no TypeScript file emits through {TS_PACKAGE} for model {literal}; add the emission points the trace spec maps"
            ),
        )];
    }
    let mut findings = Vec::new();
    let crates: BTreeSet<&PathBuf> = emitters
        .iter()
        .filter_map(|source| source.crate_dir.as_ref())
        .collect();
    let has_test = sources.iter().any(|source| {
        source.in_tests
            && tests.writes_traces(source)
            && source
                .crate_dir
                .as_ref()
                .is_some_and(|dir| tests.layout.reaches(dir, &crates))
    });
    if !has_test {
        let names: Vec<&str> = emitters.iter().map(|source| source.path.as_str()).collect();
        findings.push(Finding::error(
            NAME,
            shown,
            format!(
                "no test writes traces for {model}: no test file of the crate or package of {}, or of a crate that depends on it, creates a TraceRun or calls a function that does",
                names.join(", ")
            ),
        ));
    }
    let events = spec_events(spec);
    for (line, event) in &events {
        if !emitters
            .iter()
            .any(|source| source.emits_event(model, event))
        {
            findings.push(
                Finding::error(
                    NAME,
                    shown,
                    format!("event \"{event}\" is matched by the trace spec but no emitter of {model} sends it"),
                )
                .at_line(*line),
            );
        }
    }
    let known: BTreeSet<&str> = events.iter().map(|(_, event)| event.as_str()).collect();
    for source in &emitters {
        for emission in &source.emissions {
            let (Argument::Text(name), Argument::Text(event)) = (&emission.model, &emission.event)
            else {
                continue;
            };
            if name == model && !known.contains(event.as_str()) {
                findings.push(
                    Finding::error(
                        NAME,
                        &source.path,
                        format!("{model} event \"{event}\" is emitted but no IsEvent of {shown} matches it; map it in the trace spec or rename it"),
                    )
                    .at_line(emission.line),
                );
            }
        }
    }
    findings
}

/// Actions of the main spec's `Next` that the trace spec neither maps nor excuses.
fn check_actions(root: &Path, model: &str, trace: &str) -> Result<Vec<Finding>> {
    let main = root
        .join(MODELS_DIR)
        .join(model)
        .join(format!("{model}.tla"));
    if !main.is_file() {
        return Ok(Vec::new());
    }
    let Some(text) = walk::read_text(&main)? else {
        return Ok(Vec::new());
    };
    let shown = relative(root, &main);
    Ok(actions::unmapped(&text, trace)
        .into_iter()
        .map(|(line, action)| {
            Finding::error(
                NAME,
                &shown,
                format!("action {action} of Next has no IsEvent mapping in {model}Trace.tla; map it or add `\\* trace: not observed (reason)` above its definition"),
            )
            .at_line(line)
        })
        .collect())
}

/// The events a trace spec maps with `IsEvent("event")`.
pub(crate) fn trace_spec_events(spec: &str) -> Vec<String> {
    spec_events(spec)
        .into_iter()
        .map(|(_, event)| event)
        .collect()
}

/// `(line, event)` for each `IsEvent("event")` in the trace spec, first use only.
fn spec_events(spec: &str) -> Vec<(usize, String)> {
    let mut seen = BTreeSet::new();
    let mut events = Vec::new();
    for (index, line) in spec.lines().enumerate() {
        let code = line.split("\\*").next().unwrap_or_default();
        for (start, _) in code.match_indices(EVENT_CALL) {
            let rest = code.get(start + EVENT_CALL.len()..).unwrap_or_default();
            let Some(event) = rest.split('"').next().filter(|event| !event.is_empty()) else {
                continue;
            };
            if seen.insert(event.to_owned()) {
                events.push((index + 1, event.to_owned()));
            }
        }
    }
    events
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use std::path::PathBuf;

    use super::{constructor_calls, is_test_file, normalize, spec_events};

    #[test]
    fn test_files_sit_under_tests_or_hold_a_test_fn() {
        let krate = Some(Path::new("crate"));
        assert!(is_test_file(Path::new("crate/tests/a.rs"), krate, ""));
        assert!(is_test_file(
            Path::new("crate/src/trace_tests.rs"),
            krate,
            "#[tokio::test]\nasync fn t() {}"
        ));
        assert!(!is_test_file(
            Path::new("crate/src/lib.rs"),
            krate,
            "fn main() {}"
        ));
    }

    #[test]
    fn events_come_from_is_event_calls_outside_comments() {
        let spec = "IsClaim ==\n    /\\ IsEvent(\"Claim\")\n\\* IsEvent(\"Old\")\nIsA == IsEvent(\"Claim\") \\/ IsEvent(\"Sweep\")\n";
        assert_eq!(
            spec_events(spec),
            vec![(2, "Claim".to_owned()), (4, "Sweep".to_owned())]
        );
    }

    #[test]
    fn normalize_folds_parent_dirs_without_the_disk() {
        assert_eq!(
            normalize(Path::new("./backend/crates/app/../../tests/a.rs")),
            PathBuf::from("backend/tests/a.rs")
        );
    }

    #[test]
    fn constructor_calls_name_the_impl_type_and_function_that_create_a_run() {
        let text = "pub struct ModelTrace;\nimpl<S: Sink> Clone for Wrapper<S> {\n    fn clone(&self) -> Self { todo() }\n}\nimpl ModelTrace {\n    pub const fn disabled() -> Self { Self }\n    pub fn to_dir(dir: &Path) -> Self {\n        let run = TraceRun::new(\"p\", 0);\n    }\n}\npub async fn start() {\n    let run = TraceRun::new(\"q\", 0);\n}\n";
        assert_eq!(
            constructor_calls(text),
            vec!["ModelTrace::to_dir(".to_owned(), "start(".to_owned()]
        );
    }
}
