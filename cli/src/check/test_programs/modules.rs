//! The files a target compiles: its root and every file that a `mod`, a `#[path]` or an `include!`
//! names from there, on any platform and with any feature.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use anyhow::Result;
use proc_macro2::{Delimiter, LexError, TokenStream, TokenTree};

use super::TESTS;
use crate::check::{
    rust_tokens::{is_ident, is_punct, path_attribute, string_literal},
    walk::{self, normalize},
};

/// Methods that build a path out of directory names.
const PATH_METHODS: [&str; 2] = ["join", "push"];
const TEXT_MACROS: [&str; 2] = ["include_str", "include_bytes"];
pub(super) const WILDCARDS: [char; 4] = ['*', '{', '?', '['];

#[derive(Default)]
pub(super) struct Compiled {
    pub(super) files: BTreeSet<PathBuf>,
    pub(super) unreadable: BTreeMap<PathBuf, LexError>,
    /// Files that `include_str!` and `include_bytes!` read.
    texts: BTreeSet<PathBuf>,
    /// Directories that the code names in a string, as the components of a relative path.
    named_directories: BTreeSet<Vec<String>>,
}

impl Compiled {
    pub(super) fn read<'a>(roots: impl IntoIterator<Item = &'a PathBuf>) -> Result<Self> {
        let mut compiled = Self::default();
        let mut seen = BTreeSet::new();
        let mut open: Vec<Reference> = roots.into_iter().cloned().map(Reference::owner).collect();
        while let Some(reference) = open.pop() {
            if !reference.file.is_file() || !seen.insert(reference.clone()) {
                continue;
            }
            compiled.files.insert(reference.file.clone());
            let Some(text) = walk::read_text(&reference.file)? else {
                continue;
            };
            match text.parse::<TokenStream>() {
                Ok(tokens) => {
                    let mut reader = Reader::new(&reference.file, &mut compiled);
                    reader.visit(tokens, &Scope::of(&reference));
                    open.append(&mut reader.references);
                }
                Err(error) => {
                    compiled.unreadable.insert(reference.file, error);
                }
            }
        }
        Ok(compiled)
    }

    pub(super) fn reads_as_text(&self, file: &Path) -> bool {
        self.texts.contains(file)
    }

    pub(super) fn has_file_in(&self, directory: &Path) -> bool {
        self.files.iter().any(|file| file.starts_with(directory))
    }

    /// Whether `file` lies in a directory below `tests` that holds no compiled file and that
    /// compiled code names in a string, such as the cases of `trybuild` or a folder of fixtures.
    pub(super) fn reads_as_data(&self, file: &Path, tests: &Path) -> bool {
        file.ancestors()
            .skip(1)
            .take_while(|directory| directory.starts_with(tests) && *directory != tests)
            .filter(|directory| !self.has_file_in(directory))
            .any(|directory| {
                self.named_directories
                    .iter()
                    .any(|named| directory.ends_with(named.iter().collect::<PathBuf>()))
            })
    }
}

/// A file that source code names.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Reference {
    file: PathBuf,
    /// Its modules lie beside it, as for `mod.rs`, a target's root and a `#[path]` file. Those of
    /// any other `name.rs` lie in `name/`.
    owns_directory: bool,
}

impl Reference {
    fn owner(file: PathBuf) -> Self {
        Self {
            file,
            owns_directory: true,
        }
    }
}

/// Where the names in one block of a file point.
struct Scope {
    /// The directory of `mod name;`.
    modules: PathBuf,
    /// The directory of a `#[path]`.
    paths: PathBuf,
}

impl Scope {
    fn of(reference: &Reference) -> Self {
        let paths = parent(&reference.file);
        let modules = if reference.owns_directory {
            paths.clone()
        } else {
            reference.file.with_extension("")
        };
        Self { modules, paths }
    }

    fn inline_module(&self, name: &str, paths: &[PathBuf]) -> Self {
        let directory = match paths {
            [path, ..] => self.paths.join(path),
            [] => self.modules.join(name),
        };
        Self {
            modules: directory.clone(),
            paths: directory,
        }
    }
}

struct Reader<'a> {
    directory: PathBuf,
    references: Vec<Reference>,
    texts: &'a mut BTreeSet<PathBuf>,
    named_directories: &'a mut BTreeSet<Vec<String>>,
}

impl<'a> Reader<'a> {
    fn new(file: &Path, compiled: &'a mut Compiled) -> Self {
        Self {
            directory: parent(file),
            references: Vec::new(),
            texts: &mut compiled.texts,
            named_directories: &mut compiled.named_directories,
        }
    }

    fn visit(&mut self, tokens: TokenStream, scope: &Scope) {
        let tokens: Vec<TokenTree> = tokens.into_iter().collect();
        let mut rest = tokens.as_slice();
        let mut paths = Vec::new();
        while let [first, following @ ..] = rest {
            rest = following;
            match (first, following) {
                (hash, [TokenTree::Group(attribute), after @ ..]) if is_punct(hash, '#') => {
                    paths.extend(attribute_paths(attribute.stream()));
                    rest = after;
                }
                (keyword, [TokenTree::Ident(name), end, after @ ..])
                    if is_ident(keyword, "mod") && is_punct(end, ';') =>
                {
                    self.module(&module_name(&name.to_string()), &paths, scope);
                    paths.clear();
                    rest = after;
                }
                (keyword, [TokenTree::Ident(name), TokenTree::Group(body), after @ ..])
                    if is_ident(keyword, "mod") =>
                {
                    let inner = scope.inline_module(&module_name(&name.to_string()), &paths);
                    self.visit(body.stream(), &inner);
                    paths.clear();
                    rest = after;
                }
                (include, [bang, TokenTree::Group(argument), ..])
                    if is_ident(include, "include") && is_punct(bang, '!') =>
                {
                    if let Some(file) = only_string(argument.stream()) {
                        let file = normalize(&self.directory.join(file));
                        self.references.push(Reference::owner(file));
                    }
                }
                (TokenTree::Ident(name), [bang, TokenTree::Group(argument), after @ ..])
                    if TEXT_MACROS.iter().any(|text| name == text) && is_punct(bang, '!') =>
                {
                    if let Some(file) = only_string(argument.stream()) {
                        self.texts.insert(normalize(&self.directory.join(file)));
                    }
                    self.visit(argument.stream(), scope);
                    rest = after;
                }
                (TokenTree::Ident(method), [TokenTree::Group(argument), ..])
                    if PATH_METHODS.iter().any(|name| method == name) =>
                {
                    self.named_directories.extend(
                        only_string(argument.stream()).and_then(|path| directory(&path, true)),
                    );
                }
                (TokenTree::Literal(literal), _) => self.named_directories.extend(
                    string_literal(&literal.to_string()).and_then(|path| directory(&path, false)),
                ),
                (TokenTree::Group(group), _) => {
                    self.visit(group.stream(), scope);
                    if group.delimiter() == Delimiter::Brace {
                        paths.clear();
                    }
                }
                (end, _) if is_punct(end, ';') => paths.clear(),
                _ => {}
            }
        }
    }

    fn module(&mut self, name: &str, paths: &[PathBuf], scope: &Scope) {
        self.references.extend(
            paths
                .iter()
                .map(|path| Reference::owner(normalize(&scope.paths.join(path)))),
        );
        self.references.push(Reference {
            file: normalize(&scope.modules.join(format!("{name}.rs"))),
            owns_directory: false,
        });
        self.references.push(Reference::owner(normalize(
            &scope.modules.join(name).join("mod.rs"),
        )));
    }
}

/// The files of `#[path = "file.rs"]` and of `#[cfg_attr(condition, path = "file.rs")]`.
fn attribute_paths(attribute: TokenStream) -> Vec<PathBuf> {
    let tokens: Vec<TokenTree> = attribute.clone().into_iter().collect();
    if let [name, TokenTree::Group(arguments)] = tokens.as_slice()
        && is_ident(name, "cfg_attr")
    {
        let arguments: Vec<TokenTree> = arguments.stream().into_iter().collect();
        return arguments
            .split(|token| is_punct(token, ','))
            .skip(1)
            .flat_map(|argument| attribute_paths(argument.iter().cloned().collect()))
            .collect();
    }
    path_attribute(attribute).into_iter().collect()
}

fn module_name(name: &str) -> String {
    name.strip_prefix("r#").unwrap_or(name).to_owned()
}

fn only_string(tokens: TokenStream) -> Option<String> {
    let tokens: Vec<TokenTree> = tokens.into_iter().collect();
    match tokens.as_slice() {
        [TokenTree::Literal(literal)] => string_literal(&literal.to_string()),
        [TokenTree::Literal(literal), comma] if is_punct(comma, ',') => {
            string_literal(&literal.to_string())
        }
        _ => None,
    }
}

/// The directory that a string names. Outside a path method, a string is a path only when it goes
/// through `tests/` or ends in `.rs`, because `"/orders/{id}"` may be a URL.
fn directory(text: &str, is_path: bool) -> Option<Vec<String>> {
    let parts: Vec<&str> = text
        .split('/')
        .filter(|part| !matches!(*part, "" | "." | ".."))
        .collect();
    let tests = parts.iter().rposition(|part| *part == TESTS);
    let names_file = parts.last().is_some_and(|last| {
        Path::new(last)
            .extension()
            .is_some_and(|extension| extension == "rs")
    });
    if !is_path && tests.is_none() && !names_file {
        return None;
    }
    let directories = parts.len() - usize::from(names_file);
    let directory: Vec<String> = parts
        .get(tests.unwrap_or(0)..directories)?
        .iter()
        .take_while(|part| !part.contains(WILDCARDS))
        .map(|part| (*part).to_owned())
        .collect();
    (!directory.is_empty()).then_some(directory)
}

fn parent(file: &Path) -> PathBuf {
    file.parent().map(Path::to_owned).unwrap_or_default()
}
