//! Static resolution of Rust paths through a file's `use` items, shared by `baukit doctor` and
//! `baukit check`.

use std::sync::LazyLock;

use regex::Regex;

const LIMITING_FUNCTIONS: [&str; 2] = ["rate_limited", "protect_routes"];
const LIMITING_PATHS: [&str; 2] = [
    "baukit_ratelimit::layers",
    "baukit_push::push_sign_off_router",
];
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

/// Length of `w(` when whitespace-free `call` starts with an IP-limiting wrapper `w`:
/// `rate_limited` or `protect_routes` under any path or `use` rename,
/// `baukit_ratelimit::layers`, or `baukit_push::push_sign_off_router`, which brings its own
/// limiter.
pub(crate) fn limiting_wrapper(call: &str, imports: &Imports) -> Option<usize> {
    let length = call.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == ':'))?;
    let path = imports.expand(call.get(..length)?);
    let function = path.last()?;
    let limited = LIMITING_FUNCTIONS.contains(&function.as_str())
        || LIMITING_PATHS.contains(&path.join("::").as_str());
    (limited && call.get(length..)?.starts_with('(')).then_some(length + 1)
}

/// Names of the functions in whitespace-free `code` whose tail expression is one call to an
/// IP-limiting wrapper, optionally inside `Ok(..)` and followed by `?`. Their result is a
/// rate-limited router.
pub(crate) fn limiting_helpers(code: &str, imports: &Imports) -> Vec<String> {
    let mut helpers = Vec::new();
    for (index, _) in code.match_indices("fn") {
        let before = code.get(..index).unwrap_or_default();
        if before.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let rest = code.get(index + "fn".len()..).unwrap_or_default();
        let Some(length) = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) else {
            continue;
        };
        let (name, signature) = rest.split_at(length);
        let Some(body) = signature
            .split_once('{')
            .and_then(|(_, body)| closing(body, '{', '}').and_then(|end| body.get(..end)))
        else {
            continue;
        };
        if !name.is_empty() && tail_is_limited(body, imports) {
            helpers.push(name.to_owned());
        }
    }
    helpers
}

fn tail_is_limited(body: &str, imports: &Imports) -> bool {
    let Some(tail) = top_level_tail(body) else {
        return false;
    };
    let inner = tail
        .strip_prefix("Ok(")
        .and_then(|rest| rest.strip_suffix(')'))
        .unwrap_or(tail);
    let Some(wrapper) = limiting_wrapper(inner, imports) else {
        return false;
    };
    let arguments = inner.get(wrapper..).unwrap_or_default();
    closing(arguments, '(', ')')
        .and_then(|end| arguments.get(end + 1..))
        .is_some_and(|suffix| matches!(suffix, "" | "?"))
}

fn top_level_tail(body: &str) -> Option<&str> {
    let mut depth = 0_usize;
    let mut start = 0;
    for (offset, character) in body.char_indices() {
        match character {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            ';' if depth == 0 => start = offset + 1,
            _ => {}
        }
    }
    body.get(start..).filter(|tail| !tail.is_empty())
}

/// Offset of the bracket that closes the one opened just before `code`.
fn closing(code: &str, open: char, close: char) -> Option<usize> {
    let mut depth = 1_usize;
    code.char_indices().find_map(|(offset, character)| {
        if character == open {
            depth += 1;
        } else if character == close {
            depth -= 1;
        }
        (depth == 0).then_some(offset)
    })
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

    #[test]
    fn limiting_helpers_are_functions_whose_tail_is_a_limiting_call() {
        let code = concat!(
            "fnlimited(router:Router,late:&Late)->Router{rate_limited(router,late)}",
            "fnprotected(r:Router)->Result<Router,Error>{letx=1;Ok(protect_routes(r,x)?)}",
            "fnunwrapped(router:Router)->Router{router}",
            "fndiscarded(router:Router)->Router{rate_limited(router.clone(),late);router}",
            "fnpartial(router:Router)->Router{rate_limited(a,late).merge(router)}",
            "fncors_only(router:Router)->Router{cors(router)}",
        );
        assert_eq!(
            limiting_helpers(code, &Imports::default()),
            ["limited", "protected"]
        );
    }

    #[test]
    fn limiting_wrappers_resolve_paths_and_renames() {
        let imports = Imports::parse(
            "use crate::rate_limits::rate_limited as limit;\nuse crate::rate_limits;\nuse baukit_ratelimit::layers;\nuse baukit_push::{DeviceRegistry, push_sign_off_router};\nuse crate::cors::allow as rate_limited;",
        );
        let none = Imports::default();
        for call in [
            "limit(mcp,late)",
            "rate_limits::rate_limited(mcp,late)",
            "layers(mcp,store)",
            "push_sign_off_router(registry,store,limits)",
            "baukit_push::push_sign_off_router(registry,store,limits)",
            "crate::x::protect_routes(mcp)",
        ] {
            assert!(limiting_wrapper(call, &imports).is_some(), "{call}");
        }
        assert_eq!(limiting_wrapper("rate_limited(mcp)", &none), Some(13));
        for call in [
            "rate_limited(mcp)",
            "not_rate_limited(mcp)",
            "rate_limited::other(mcp)",
            "layers(mcp)",
            "crate::push::push_sign_off_router(registry)",
            "self.rate_limited(mcp)",
        ] {
            let imports = if call == "layers(mcp)" {
                &none
            } else {
                &imports
            };
            assert_eq!(limiting_wrapper(call, imports), None, "{call}");
        }
    }
}
