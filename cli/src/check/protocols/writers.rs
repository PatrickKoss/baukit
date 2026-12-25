//! Finds every production function that writes a table, in every crate of the repository.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, fs,
    path::{Component, Path, PathBuf},
    sync::LazyLock,
};

use anyhow::{Context, Result, anyhow};
use regex::Regex;

use super::{
    rust_source::{self, Body, PLACEHOLDER, Source, Text, Unit, UnitKind},
    sql::{self, Shape},
};
use crate::check::{relative, walk};

/// Constants may be built from constants; a deeper chain is a cycle.
const DEEPEST_CONSTANT: usize = 8;
const TEST_DIRECTORIES: [&str; 5] = ["tests", "benches", "examples", "fuzz", "baukit-test"];
const MIGRATIONS: &str = "migrations";

static WRITE_KEYWORD: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:update|insert\s+into|delete\s+from|merge\s+into|truncate|copy)\b|\.sql\b|\bset\s",
    )
});

/// A function in a file, written `path#name`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Function {
    pub path: String,
    pub name: String,
}

impl fmt::Display for Function {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}#{}", self.path, self.name)
    }
}

/// One write of a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableWrite {
    pub function: Function,
    /// The file and line of the SQL, which differ from the function's when a constant holds it.
    pub path: String,
    pub line: usize,
    pub shapes: BTreeSet<Shape>,
}

/// The writes of every table, by table name.
pub type Writers = BTreeMap<String, Vec<TableWrite>>;

struct File {
    path: String,
    absolute: PathBuf,
    source: Source,
}

/// Reads every crate under `root` that has a SQL write outside its tests and migrations.
pub fn find(root: &Path, lease_columns: &[String]) -> Result<Writers> {
    let mut writers = Writers::new();
    for (directory, paths) in crates(root)? {
        let files = read_crate(root, &paths)?;
        let names = Constants::of(&files);
        for (index, file) in files.iter().enumerate() {
            for unit in &file.source.units {
                let functions = names.users(index, unit);
                for text in &unit.texts {
                    let Some(sql) = names.sql(index, text, &directory)? else {
                        continue;
                    };
                    for write in sql::writes(&sql, lease_columns)? {
                        let entry = writers.entry(write.table).or_default();
                        entry.extend(functions.iter().map(|function| TableWrite {
                            function: function.clone(),
                            path: file.path.clone(),
                            line: text.line,
                            shapes: write.shapes.clone(),
                        }));
                    }
                }
            }
        }
    }
    Ok(writers)
}

/// The production Rust files of each crate directory.
fn crates(root: &Path) -> Result<BTreeMap<PathBuf, Vec<PathBuf>>> {
    let listed = walk::files(root, |path| {
        path.extension().is_some_and(|extension| extension == "rs")
            || walk::file_name(path) == "Cargo.toml"
    })?;
    let (manifests, sources): (Vec<PathBuf>, Vec<PathBuf>) = listed
        .into_iter()
        .partition(|path| walk::file_name(path) == "Cargo.toml");
    let directories: BTreeSet<&Path> = manifests.iter().filter_map(|path| path.parent()).collect();
    let mut crates: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
    for path in sources {
        let inside = path.strip_prefix(root).unwrap_or(&path);
        if is_test_path(inside) || is_template(inside) {
            continue;
        }
        let directory = path
            .ancestors()
            .find(|ancestor| directories.contains(ancestor))
            .unwrap_or(root)
            .to_path_buf();
        crates.entry(directory).or_default().push(path);
    }
    Ok(crates)
}

fn is_test_path(path: &Path) -> bool {
    let is_test_directory = path.components().any(|component| {
        matches!(component, Component::Normal(name)
            if TEST_DIRECTORIES.iter().any(|directory| name == *directory))
    });
    let name = walk::file_name(path);
    is_test_directory
        || name == "tests.rs"
        || name.ends_with("_tests.rs")
        || name.ends_with("_test.rs")
}

/// Whether a directory has a placeholder such as `__app__` as its name. Such a file is not Rust or
/// TypeScript before a product is generated from it, and the product is checked instead.
pub fn is_template(path: &Path) -> bool {
    path.components().any(|component| {
        component
            .as_os_str()
            .to_str()
            .and_then(|name| name.strip_prefix("__")?.split_once("__"))
            .is_some_and(|(placeholder, _)| placeholder != "tests" && !placeholder.is_empty())
    })
}

fn read_crate(root: &Path, paths: &[PathBuf]) -> Result<Vec<File>> {
    let keyword = WRITE_KEYWORD.as_ref().map_err(Clone::clone)?;
    let mut texts = Vec::new();
    for path in paths {
        if let Some(text) = walk::read_text(path)? {
            texts.push((path, text));
        }
    }
    if !texts.iter().any(|(_, text)| keyword.is_match(text)) {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    for (path, text) in texts {
        let source = match rust_source::read(path, &text) {
            Ok(source) => source,
            Err(_) if !keyword.is_match(&text) => continue,
            Err(error) => {
                return Err(anyhow!("{error}"))
                    .with_context(|| format!("failed to read {} as Rust", path.display()));
            }
        };
        files.push(File {
            path: relative(root, path),
            absolute: path.clone(),
            source,
        });
    }
    Ok(without_test_files(files))
}

fn without_test_files(files: Vec<File>) -> Vec<File> {
    let test_modules: Vec<PathBuf> = files
        .iter()
        .flat_map(|file| {
            let directory = file.absolute.parent().unwrap_or(Path::new(""));
            let own = file
                .source
                .is_test_only
                .then(|| file.absolute.with_extension(""));
            file.source
                .test_modules
                .iter()
                .map(|module| directory.join(module))
                .chain(own)
        })
        .collect();
    files
        .into_iter()
        .filter(|file| {
            let module = file.absolute.with_extension("");
            !test_modules
                .iter()
                .any(|test| module.starts_with(test) || file.absolute == *test)
        })
        .collect()
}

/// The constants of one crate, by name.
struct Constants<'a> {
    files: &'a [File],
    /// The file index and unit of each constant.
    by_name: BTreeMap<&'a str, Vec<(usize, &'a Unit)>>,
}

impl<'a> Constants<'a> {
    fn of(files: &'a [File]) -> Self {
        let mut by_name: BTreeMap<&str, Vec<(usize, &Unit)>> = BTreeMap::new();
        for (index, file) in files.iter().enumerate() {
            for unit in &file.source.units {
                if unit.kind == UnitKind::Constant {
                    by_name.entry(&unit.name).or_default().push((index, unit));
                }
            }
        }
        Self { files, by_name }
    }

    /// The constant that `name` means in the file `index`: its own, or the crate's.
    fn resolve(&self, index: usize, name: &str) -> Option<(usize, &'a Unit)> {
        let declared = self.by_name.get(name)?;
        declared
            .iter()
            .find(|(file, _)| *file == index)
            .or_else(|| declared.first())
            .copied()
    }

    /// The functions that run the SQL of `unit`. A constant no function mentions stands for itself.
    fn users(&self, index: usize, unit: &'a Unit) -> Vec<Function> {
        if unit.kind == UnitKind::Function {
            return self.function(index, unit).into_iter().collect();
        }
        let mut reached: Vec<(usize, &Unit)> = vec![(index, unit)];
        let mut functions = BTreeSet::new();
        let mut next = 0;
        while let Some(&(owner, constant)) = reached.get(next) {
            next += 1;
            for (user_index, user) in self.mentioning(owner, constant) {
                if user.kind == UnitKind::Function {
                    functions.extend(self.function(user_index, user));
                } else if !reached.iter().any(|(_, known)| std::ptr::eq(*known, user)) {
                    reached.push((user_index, user));
                }
            }
        }
        if functions.is_empty() {
            functions.extend(self.function(index, unit));
        }
        functions.into_iter().collect()
    }

    fn mentioning(&self, owner: usize, constant: &'a Unit) -> Vec<(usize, &'a Unit)> {
        self.files
            .iter()
            .enumerate()
            .flat_map(|(index, file)| file.source.units.iter().map(move |unit| (index, unit)))
            .filter(|(index, unit)| {
                unit.mentions.contains(&constant.name)
                    && self
                        .resolve(*index, &constant.name)
                        .is_some_and(|(found, _)| found == owner)
            })
            .collect()
    }

    fn function(&self, index: usize, unit: &Unit) -> Option<Function> {
        Some(Function {
            path: self.files.get(index)?.path.clone(),
            name: unit.name.clone(),
        })
    }

    /// The SQL of `text` with every constant filled in. Migrations are not writers.
    fn sql(&self, index: usize, text: &Text, crate_directory: &Path) -> Result<Option<String>> {
        let source_directory = self
            .files
            .get(index)
            .and_then(|file| file.absolute.parent())
            .unwrap_or(crate_directory);
        let file = match &text.body {
            Body::Inline(sql) => return Ok(Some(self.filled(index, sql, 0)?)),
            Body::BesideSource(file) => source_directory.join(file),
            Body::InCrate(file) => crate_directory.join(file),
        };
        if file.components().any(|part| part.as_os_str() == MIGRATIONS) {
            return Ok(None);
        }
        fs::read_to_string(&file)
            .with_context(|| format!("failed to read the SQL file {}", file.display()))
            .map(Some)
    }

    fn filled(&self, index: usize, sql: &str, depth: usize) -> Result<String> {
        let placeholder = PLACEHOLDER.as_ref().map_err(Clone::clone)?;
        let mut filled = String::with_capacity(sql.len());
        let mut end = 0;
        for captures in placeholder.captures_iter(sql) {
            let Some(whole) = captures.get(0) else {
                continue;
            };
            filled.push_str(sql.get(end..whole.start()).unwrap_or_default());
            end = whole.end();
            match self.resolve(index, &captures[1]) {
                Some((owner, constant))
                    if depth < DEEPEST_CONSTANT && !constant.texts.is_empty() =>
                {
                    for text in &constant.texts {
                        if let Body::Inline(part) = &text.body {
                            filled.push_str(&self.filled(owner, part, depth + 1)?);
                        }
                    }
                }
                _ => filled.push_str(whole.as_str()),
            }
        }
        filled.push_str(sql.get(end..).unwrap_or_default());
        Ok(filled)
    }
}
