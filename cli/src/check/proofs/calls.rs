use std::collections::BTreeSet;

use anyhow::Result;
use regex::Regex;

use super::{
    headers::Proof,
    source::{Function, Source, last_segment, slice},
    tree::{Location, Tree},
};

const CALL: &str = r"(?P<method>\.\s*)?(?P<path>\b(?:[A-Za-z_]\w*\s*::\s*)*[A-Za-z_]\w*)\s*(?:::\s*<[^;{}]*?>\s*)?\(";
const USE: &str = r"(?m)^\s*(?:pub(?:\([^)]*\))?\s+)?use\s+(?P<tree>[^;]+);";
const RELATIVE: [&str; 2] = ["self", "super"];

/// Follows the calls of a harness through the functions of its own file.
pub struct CallFinder {
    call: Regex,
    import: Regex,
}

/// A name that a `use` brings into the scope that starts at `scope`.
struct Import {
    scope: usize,
    name: String,
    path: Vec<String>,
}

struct Call<'a> {
    path: Vec<&'a str>,
    is_method: bool,
    offset: usize,
}

/// What the calls of one harness reach.
#[derive(Default)]
struct Reached {
    functions: BTreeSet<Location>,
    outside: BTreeSet<Vec<String>>,
    outside_methods: BTreeSet<String>,
}

impl CallFinder {
    pub fn new() -> Result<Self> {
        Ok(Self {
            call: Regex::new(CALL)?,
            import: Regex::new(USE)?,
        })
    }

    /// The guarded functions that neither the harness nor a helper in its file calls.
    pub fn missing<'a>(&self, proof: &'a Proof, tree: &Tree) -> Vec<&'a str> {
        let Some(source) = tree.sources.get(&proof.path) else {
            return Vec::new();
        };
        let Some(harness) = harness_function(source, proof) else {
            return Vec::new();
        };
        let reached = self.reached(&proof.path, source, harness);
        proof
            .guards
            .iter()
            .map(String::as_str)
            .filter(|guard| !calls(&reached, guard, &proof.path, tree))
            .collect()
    }

    fn reached(&self, path: &str, source: &Source, harness: &Function) -> Reached {
        let imports = self.imports(source);
        let mut reached = Reached::default();
        let mut pending = vec![harness];
        while let Some(function) = pending.pop() {
            for call in self.calls_in(source, function) {
                let targets = local_targets(source, harness, &call, &imports);
                if targets.is_empty() {
                    reached.add_outside(&call, &imports);
                }
                pending.extend(
                    targets
                        .into_iter()
                        .filter(|target| reached.functions.insert(Location::new(path, target))),
                );
            }
        }
        reached
    }

    fn calls_in<'a>(&self, source: &'a Source, function: &Function) -> Vec<Call<'a>> {
        self.call
            .captures_iter(slice(&source.code, function.body..function.span.end))
            .filter_map(|found| {
                let path = found.name("path")?;
                Some(Call {
                    path: path.as_str().split("::").map(str::trim).collect(),
                    is_method: found.name("method").is_some(),
                    offset: function.body + path.start(),
                })
            })
            .collect()
    }

    fn imports(&self, source: &Source) -> Vec<Import> {
        let mut imports = Vec::new();
        for tree in self
            .import
            .captures_iter(&source.code)
            .filter_map(|found| found.name("tree"))
        {
            let scopes = source.scopes(tree.start());
            let scope = scopes.first().map_or(0, |scope| scope.start);
            let flat = tree
                .as_str()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let mut names = Vec::new();
            add_use_tree(&flat, &[], &mut names);
            imports.extend(
                names
                    .into_iter()
                    .map(|(name, path)| Import { scope, name, path }),
            );
        }
        imports
    }
}

impl Reached {
    fn add_outside(&mut self, call: &Call<'_>, imports: &[Import]) {
        let Some((first, rest)) = call.path.split_first() else {
            return;
        };
        if call.is_method {
            self.outside_methods.insert((*first).to_owned());
            return;
        }
        let mut path = imports
            .iter()
            .rev()
            .find(|import| import.name == *first)
            .map_or_else(|| vec![(*first).to_owned()], |import| import.path.clone());
        path.extend(rest.iter().map(|segment| (*segment).to_owned()));
        self.outside.insert(path);
    }
}

/// `a::{b as c, d::*}` adds `c` and keeps globs out, because they name nothing.
fn add_use_tree(tree: &str, prefix: &[String], imports: &mut Vec<(String, Vec<String>)>) {
    let tree = tree.trim();
    let (head, group) = match tree.split_once('{') {
        Some((head, group)) => (head, Some(group.trim_end().trim_end_matches('}'))),
        None => (tree, None),
    };
    let (head, alias) = match head.split_once(" as ") {
        Some((head, alias)) if group.is_none() => (head, Some(alias.trim())),
        _ => (head, None),
    };
    let mut path = prefix.to_vec();
    path.extend(
        head.split("::")
            .map(str::trim)
            .filter(|segment| !segment.is_empty())
            .map(str::to_owned),
    );
    if let Some(group) = group {
        for branch in split_branches(group) {
            add_use_tree(branch, &path, imports);
        }
        return;
    }
    if path.len() > 1 && path.last().is_some_and(|last| last == "self") {
        path.pop();
    }
    if let Some(name) = alias.or(path.last().map(String::as_str)).map(str::to_owned)
        && name != "*"
    {
        imports.push((name, path));
    }
}

fn split_branches(group: &str) -> Vec<&str> {
    let mut depth = 0_i32;
    group
        .split(|symbol| {
            match symbol {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
            symbol == ',' && depth == 0
        })
        .filter(|branch| !branch.trim().is_empty())
        .collect()
}

fn harness_function<'a>(source: &'a Source, proof: &Proof) -> Option<&'a Function> {
    source.functions.iter().find(|function| {
        let line = slice(&source.code, 0..function.span.start)
            .matches('\n')
            .count()
            + 1;
        function.name == proof.name && line == proof.line
    })
}

/// The functions of the same file that `call` can mean.
fn local_targets<'a>(
    source: &'a Source,
    harness: &Function,
    call: &Call<'_>,
    imports: &[Import],
) -> Vec<&'a Function> {
    let Some((name, qualifiers)) = call.path.split_last() else {
        return Vec::new();
    };
    if call.is_method || qualifiers.last() == Some(&"Self") {
        return method_targets(source, harness, name);
    }
    match qualifiers.last() {
        Some(qualifier) if !RELATIVE.contains(qualifier) => {
            source.container_functions(qualifier, name)
        }
        Some(_) => {
            let supers = qualifiers.iter().filter(|segment| **segment == "super");
            let scopes = source.module_scopes(call.offset);
            scopes
                .get(supers.count())
                .map(|scope| source.functions_in(name, scope))
                .unwrap_or_default()
        }
        None => scoped_targets(source, name, call.offset, imports),
    }
}

/// The innermost function called `name` around `offset`, unless an import from elsewhere hides it.
fn scoped_targets<'a>(
    source: &'a Source,
    name: &str,
    offset: usize,
    imports: &[Import],
) -> Vec<&'a Function> {
    for scope in source.scopes(offset) {
        let found = source.functions_in(name, &scope);
        let is_hidden = imports.iter().any(|import| {
            import.scope == scope.start
                && import.name == name
                && !import
                    .path
                    .first()
                    .is_some_and(|first| RELATIVE.contains(&first.as_str()))
        });
        if !found.is_empty() || is_hidden {
            return found;
        }
    }
    Vec::new()
}

/// A method defined next to the harness hides the methods of the same name further out.
fn method_targets<'a>(source: &'a Source, harness: &Function, name: &str) -> Vec<&'a Function> {
    source
        .scopes(harness.span.start)
        .iter()
        .map(|scope| {
            source
                .functions
                .iter()
                .filter(|function| function.name == name && scope.contains(&function.span.start))
                .collect::<Vec<_>>()
        })
        .find(|found| !found.is_empty())
        .unwrap_or_default()
}

fn calls(reached: &Reached, guard: &str, harness_path: &str, tree: &Tree) -> bool {
    let targets = tree.resolve(guard);
    if targets
        .iter()
        .any(|target| reached.functions.contains(target))
    {
        return true;
    }
    let own_crate = tree.crate_of(harness_path).unwrap_or_default();
    (is_method(guard) && reached.outside_methods.contains(last_segment(guard)))
        || reached
            .outside
            .iter()
            .any(|path| names_guard(path, guard, own_crate, &targets, tree))
}

/// `Type::method`, with a type in front of the name.
fn is_method(guard: &str) -> bool {
    guard
        .rsplit("::")
        .nth(1)
        .is_some_and(|owner| owner.starts_with(char::is_uppercase))
}

/// Whether a path from outside the file leads to the guard. A path that resolves to another
/// function is a copy, and one that resolves to nothing is a re-export of the same crate.
fn names_guard(
    path: &[String],
    guard: &str,
    own_crate: &str,
    targets: &[Location],
    tree: &Tree,
) -> bool {
    if path.last().map(String::as_str) != Some(last_segment(guard)) {
        return false;
    }
    let guard_crate = guard.split("::").next().unwrap_or_default();
    let is_relative = path
        .first()
        .is_some_and(|first| RELATIVE.contains(&first.as_str()));
    if is_relative || path.len() == 1 {
        let tail: Vec<&str> = path
            .iter()
            .map(String::as_str)
            .skip_while(|segment| RELATIVE.contains(segment))
            .collect();
        return guard_crate == own_crate
            && format!("::{guard}").ends_with(&format!("::{}", tail.join("::")));
    }
    let mut segments: Vec<&str> = path.iter().map(String::as_str).collect();
    if let Some(first) = segments.first_mut().filter(|first| **first == "crate") {
        *first = own_crate;
    }
    let found = tree.resolve(&segments.join("::"));
    if found.is_empty() {
        return segments.first() == Some(&guard_crate);
    }
    found.iter().any(|location| targets.contains(location))
}
