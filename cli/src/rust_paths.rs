//! Static resolution of Rust paths through a file's `use` items, shared by `baukit doctor` and
//! `baukit check`.

use std::sync::LazyLock;

use regex::Regex;

const TEST_MODULE: &str = "#[cfg(test)]";
const RENAME: char = '@';
static CALL: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"(?P<keyword>\bfn\s+)?(?P<path>\b\w+(?:\s*::\s*\w+)*)\s*\("));

/// One call in a file: its path with imports resolved, and whether it is a method call.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Call {
    pub(crate) path: Vec<String>,
    pub(crate) method: bool,
}

/// The calls in `code`, whose comments and strings are already blanked. Definitions and bare
/// imports are no calls.
pub(crate) fn calls(code: &str, imports: &Imports) -> Result<Vec<Call>, regex::Error> {
    let pattern = CALL.as_ref().map_err(Clone::clone)?;
    Ok(pattern
        .captures_iter(code)
        .filter(|found| found.name("keyword").is_none())
        .filter_map(|found| {
            let path = found.name("path")?;
            let method = code.get(..path.start())?.trim_end().ends_with('.');
            let compact: String = path.as_str().split_whitespace().collect();
            let path = if method {
                vec![compact]
            } else {
                imports.expand(&compact)
            };
            Some(Call { path, method })
        })
        .collect())
}

/// The `use` items of one file: names bound to paths, and glob imports.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Imports {
    pub(crate) names: Vec<(String, Vec<String>)>,
    pub(crate) globs: Vec<Vec<String>>,
}

impl Imports {
    /// Reads the `use` items of `code` (comments and strings already blanked) before the first
    /// `#[cfg(test)]`.
    pub(crate) fn parse(code: &str) -> Self {
        let code = code.split(TEST_MODULE).next().unwrap_or(code);
        let mut imports = Self::default();
        for (index, _) in code.match_indices("use") {
            let before = code.get(..index).unwrap_or_default();
            let after = code.get(index + "use".len()..).unwrap_or_default();
            if before.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                || !after.starts_with(char::is_whitespace)
            {
                continue;
            }
            let Some((item, _)) = after.split_once(';') else {
                continue;
            };
            let tree = item
                .split_whitespace()
                .map(|token| if token == "as" { "@" } else { token })
                .collect::<String>();
            let tree = tree.strip_prefix("::").unwrap_or(&tree);
            imports.add(&[], tree);
        }
        imports
    }

    fn add(&mut self, prefix: &[String], tree: &str) {
        if let Some((head, rest)) = tree.split_once('{') {
            let mut prefix = prefix.to_vec();
            prefix.extend(segments(head.trim_end_matches(':')));
            let inner = rest.strip_suffix('}').unwrap_or(rest);
            for part in top_level_items(inner) {
                self.add(&prefix, part);
            }
            return;
        }
        let (path, alias) = match tree.split_once(RENAME) {
            Some((path, alias)) => (path, Some(alias)),
            None => (tree, None),
        };
        let mut full = prefix.to_vec();
        full.extend(segments(path));
        if full.last().is_some_and(|last| last == "*") {
            full.pop();
            self.globs.push(full);
            return;
        }
        if full.last().is_some_and(|last| last == "self") {
            full.pop();
        }
        let Some(name) = alias.or_else(|| full.last().map(String::as_str)) else {
            return;
        };
        if name != "_" && !name.is_empty() {
            self.names.push((name.to_owned(), full));
        }
    }

    /// `path` with its first segment replaced by the path an import binds to it.
    pub(crate) fn expand(&self, path: &str) -> Vec<String> {
        let mut parts = segments(path);
        let Some(first) = parts.first() else {
            return parts;
        };
        if let Some((_, target)) = self.names.iter().find(|(name, _)| name == first) {
            let mut expanded = target.clone();
            expanded.extend(parts.drain(1..));
            return expanded;
        }
        parts
    }
}

fn top_level_items(group: &str) -> impl Iterator<Item = &str> {
    let mut depth = 0_usize;
    group
        .split(move |character| {
            match character {
                '{' => depth += 1,
                '}' => depth = depth.saturating_sub(1),
                _ => {}
            }
            depth == 0 && character == ','
        })
        .filter(|part| !part.is_empty())
}

fn segments(path: &str) -> Vec<String> {
    path.split("::")
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(value: &str) -> Vec<String> {
        segments(value)
    }

    #[test]
    fn imports_cover_simple_grouped_renamed_self_and_glob_items() {
        let imports = Imports::parse(
            "use crate::compose::mcp;\npub use super::limits::{self, rate_limited as limit, nested::{deep, other as _}};\nuse self::wiring::*;\nfn reuse() {}\n#[cfg(test)]\nuse tests::hidden;",
        );
        assert_eq!(
            imports.names,
            [
                ("mcp".to_owned(), path("crate::compose::mcp")),
                ("limits".to_owned(), path("super::limits")),
                ("limit".to_owned(), path("super::limits::rate_limited")),
                ("deep".to_owned(), path("super::limits::nested::deep")),
            ]
        );
        assert_eq!(imports.globs, [path("self::wiring")]);
    }
}
