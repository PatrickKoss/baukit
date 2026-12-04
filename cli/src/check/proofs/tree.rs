use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    path::Path,
};

use anyhow::{Context, Result};

use super::{
    super::{relative, walk},
    headers::{HeaderParser, Misplaced, Mutant, Proof},
    source::{Function, Scanner, Source, slice},
};

/// The Rust files below one directory, with paths relative to it.
pub struct Tree {
    pub sources: BTreeMap<String, Source>,
    crates: BTreeMap<String, String>,
}

/// A function in a file of the tree.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Location {
    pub path: String,
    pub start: usize,
    pub end: usize,
}

impl Location {
    pub fn new(path: &str, function: &Function) -> Self {
        Self {
            path: path.to_owned(),
            start: function.span.start,
            end: function.span.end,
        }
    }

    pub fn span(&self) -> Range<usize> {
        self.start..self.end
    }
}

impl Tree {
    pub fn load(root: &Path, directory: &Path) -> Result<Self> {
        let scanner = Scanner::new()?;
        let mut tree = Self {
            sources: BTreeMap::new(),
            crates: BTreeMap::new(),
        };
        for path in walk::files_under(root, directory, is_rust_input)? {
            let Some(text) = walk::read_text(&path)? else {
                continue;
            };
            let shown = relative(directory, &path);
            if walk::file_name(&path) == "Cargo.toml" {
                tree.add_manifest(&shown, &text)?;
            } else {
                tree.sources.insert(shown, scanner.scan(text));
            }
        }
        Ok(tree)
    }

    fn add_manifest(&mut self, path: &str, text: &str) -> Result<()> {
        let manifest: toml::Table =
            toml::from_str(text).with_context(|| format!("invalid TOML in {path}"))?;
        let name = manifest
            .get("package")
            .and_then(|package| package.get("name"))
            .and_then(toml::Value::as_str);
        if let Some(name) = name {
            let directory = path.strip_suffix("Cargo.toml").unwrap_or_default();
            self.crates
                .insert(name.replace('-', "_"), format!("{directory}src"));
        }
        Ok(())
    }

    pub fn collect(&self, parser: &HeaderParser) -> (Vec<Proof>, Vec<Misplaced>) {
        let mut proofs = Vec::new();
        let mut misplaced = Vec::new();
        for (path, source) in &self.sources {
            let (found, errors) = parser.proofs_in(path, source);
            proofs.extend(found);
            misplaced.extend(errors);
        }
        (proofs, misplaced)
    }

    /// The crate whose `src` directory holds `path`.
    pub fn crate_of(&self, path: &str) -> Option<&str> {
        self.crates
            .iter()
            .filter(|(_, source)| path.starts_with(&format!("{source}/")))
            .max_by_key(|(_, source)| source.len())
            .map(|(name, _)| name.as_str())
    }

    /// Every function that `guard` names. A method can have one location per impl block.
    pub fn resolve(&self, guard: &str) -> Vec<Location> {
        let segments: Vec<&str> = guard.split("::").collect();
        let [crate_name, modules @ .., name] = segments.as_slice() else {
            return Vec::new();
        };
        let Some(source) = self.crates.get(*crate_name) else {
            return Vec::new();
        };
        if let Some((path, file)) = self.module_file(source, modules) {
            return locations(path, file.functions_in(name, &(0..file.code.len())));
        }
        let Some((container, modules)) = modules.split_last() else {
            return Vec::new();
        };
        self.module_file(source, modules)
            .map(|(path, file)| locations(path, file.container_functions(container, name)))
            .unwrap_or_default()
    }

    fn module_file(&self, source: &str, modules: &[&str]) -> Option<(&str, &Source)> {
        let base = std::iter::once(source)
            .chain(modules.iter().copied())
            .collect::<Vec<_>>()
            .join("/");
        let candidates = if modules.is_empty() {
            [format!("{base}/lib.rs"), format!("{base}/main.rs")]
        } else {
            [format!("{base}/mod.rs"), format!("{base}.rs")]
        };
        candidates
            .iter()
            .find_map(|path| self.sources.get_key_value(path))
            .map(|(path, file)| (path.as_str(), file))
    }

    /// How often `mutant.old` occurs inside the guarded functions of `mutant.file`.
    fn occurrences(&self, mutant: &Mutant, guards: &[String]) -> usize {
        let Some(source) = self.sources.get(&mutant.file) else {
            return 0;
        };
        let spans: BTreeSet<Location> = guards
            .iter()
            .flat_map(|guard| self.resolve(guard))
            .filter(|location| location.path == mutant.file)
            .collect();
        let offsets: BTreeSet<usize> = spans
            .iter()
            .flat_map(|location| {
                slice(&source.text, location.span())
                    .as_bytes()
                    .windows(mutant.old.len())
                    .enumerate()
                    .filter(|(_, window)| *window == mutant.old.as_bytes())
                    .map(|(offset, _)| location.start + offset)
            })
            .collect();
        offsets.len()
    }

    fn mutant_error(&self, mutant: &Mutant, guards: &[String]) -> Option<String> {
        if mutant.old == mutant.new {
            return Some(format!("mutant `{}` changes nothing", mutant.old));
        }
        let count = self.occurrences(mutant, guards);
        (count != 1).then(|| {
            format!(
                "mutant text `{}` occurs {count} times in the guarded code of {}",
                mutant.old, mutant.file
            )
        })
    }

    pub fn header_errors(&self, proof: &Proof) -> Vec<String> {
        let mut errors: Vec<String> = proof
            .malformed
            .iter()
            .map(|line| format!("malformed header line `{line}`"))
            .collect();
        let missing = [
            (proof.is_kani && proof.bounds.is_none(), "Bounds:"),
            (proof.guards.is_empty(), "Guards:"),
            (proof.mutants.is_empty(), "Mutant:"),
        ];
        errors.extend(
            missing
                .iter()
                .filter(|(is_missing, _)| *is_missing)
                .map(|(_, line)| format!("no `{line}` doc line")),
        );
        errors.extend(
            proof
                .guards
                .iter()
                .filter(|guard| self.resolve(guard).is_empty())
                .map(|guard| format!("`Guards: {guard}` names no function")),
        );
        errors.extend(
            proof
                .mutants
                .iter()
                .filter_map(|mutant| self.mutant_error(mutant, &proof.guards)),
        );
        errors
    }
}

fn is_rust_input(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "rs")
        || walk::file_name(path) == "Cargo.toml"
}

fn locations(path: &str, functions: Vec<&Function>) -> Vec<Location> {
    functions
        .into_iter()
        .map(|function| Location::new(path, function))
        .collect()
}
