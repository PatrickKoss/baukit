use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Result;

use super::{CheckContext, Finding, Rule, relative, walk};

const NAME: &str = "model-traces";
const MODELS_DIR: &str = "models";
const EMIT_MACRO: &str = "trace_event!";
const EMIT_RECORD: &str = "TraceRecord::new(";
const TRACE_RUN: &str = "TraceRun::new(";
const EVENT_CALL: &str = "IsEvent(\"";
const TS_PACKAGE: &str = "@baukit/trace-validation";
const TS_EMIT: &str = ".emit(";
const TS_TRACE_RUN: &str = "new TraceRun(";
const TS_EXTENSIONS: [&str; 2] = ["ts", "tsx"];

/// Every model with a `models/<Name>/<Name>Trace.tla` has code that emits its events and a
/// test that writes its traces, and every event the trace spec matches is still emitted.
///
/// An emitter is a `.rs` file that calls `trace_event!` or builds a `TraceRecord::new(` for a
/// database-ordered line, and holds the string literal `"<Name>"`, or a TypeScript test file that
/// imports `@baukit/trace-validation`, calls `.emit(` and holds `'<Name>'` or `"<Name>"`; its test
/// is a `*.test.ts` file of the same package that creates a `new TraceRun(`.
/// An event name is emitted when its literal sits in one of those files, which also covers a
/// `trace_event!` whose `event:` comes from a helper in the same file. The trace test is a file
/// of an emitter's crate that creates a `TraceRun` and sits under `tests/` or holds a test fn. A renamed event in code then
/// fails here before TLC runs.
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
        let mut sources = rust_sources(context.root)?;
        sources.extend(typescript_sources(context.root)?);
        let mut findings = Vec::new();
        for (model, spec) in specs {
            let Some(text) = walk::read_text(&spec)? else {
                continue;
            };
            let shown = relative(context.root, &spec);
            findings.extend(check_model(&model, &shown, &text, &sources));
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
}

impl Source {
    fn names(&self, value: &str) -> bool {
        self.text.contains(&format!("\"{value}\""))
            || (self.language == Language::TypeScript && self.text.contains(&format!("'{value}'")))
    }

    fn emits(&self, model: &str) -> bool {
        let calls = match self.language {
            Language::Rust => self.text.contains(EMIT_MACRO) || self.text.contains(EMIT_RECORD),
            Language::TypeScript => {
                self.in_tests && self.text.contains(TS_PACKAGE) && self.text.contains(TS_EMIT)
            }
        };
        calls && self.names(model)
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

fn rust_sources(root: &Path) -> Result<Vec<Source>> {
    let files = walk::files(root, |path| {
        path.extension().is_some_and(|extension| extension == "rs")
    })?;
    let mut sources = Vec::new();
    for path in files {
        let Some(text) = walk::read_text(&path)? else {
            continue;
        };
        let crate_dir = unit_dir(root, &path, "Cargo.toml");
        let in_tests = is_test_file(&path, crate_dir.as_deref(), &text);
        sources.push(Source {
            path: relative(root, &path),
            crate_dir,
            in_tests,
            text,
            language: Language::Rust,
        });
    }
    Ok(sources)
}

/// TypeScript test files outside `node_modules` that use the trace emitter package.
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

/// The nearest directory above `path`, inside `root`, that holds `manifest`.
fn unit_dir(root: &Path, path: &Path, manifest: &str) -> Option<PathBuf> {
    path.ancestors()
        .skip(1)
        .take_while(|dir| dir.starts_with(root))
        .find(|dir| dir.join(manifest).is_file())
        .map(Path::to_path_buf)
}

fn check_model(model: &str, shown: &str, spec: &str, sources: &[Source]) -> Vec<Finding> {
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
                "no Rust file calls {EMIT_MACRO} or {EMIT_RECORD} and no TypeScript test emits through {TS_PACKAGE} for model {literal}; add the emission points the trace spec maps"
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
            && source.creates_run()
            && source
                .crate_dir
                .as_ref()
                .is_some_and(|dir| crates.contains(dir))
    });
    if !has_test {
        let names: Vec<&str> = emitters.iter().map(|source| source.path.as_str()).collect();
        findings.push(Finding::error(
            NAME,
            shown,
            format!(
                "no test writes traces for {model}: no test file of the crate or package of {} creates a TraceRun",
                names.join(", ")
            ),
        ));
    }
    for (line, event) in spec_events(spec) {
        let quoted = format!("\"{event}\"");
        if !emitters.iter().any(|source| source.names(&event)) {
            findings.push(
                Finding::error(
                    NAME,
                    shown,
                    format!("event {quoted} is matched by the trace spec but no emitter of {model} names it"),
                )
                .at_line(line),
            );
        }
    }
    findings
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

    use super::{is_test_file, spec_events};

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
}
