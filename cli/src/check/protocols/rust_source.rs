//! Reads the string constants of a Rust file and the function or constant each one stands in.
//!
//! A text keeps every name it is built from as `{NAME}`: `concat!(A, "x")` becomes `{A}x`, which is
//! also how a format string names a constant.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::LazyLock,
};

use proc_macro2::{Delimiter, LexError, TokenStream, TokenTree};
use regex::Regex;

use crate::check::rust_tokens::{after_item, is_ident, is_punct, is_test_attribute};

pub static PLACEHOLDER: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"\{([A-Za-z_][A-Za-z0-9_]*)\}"));

/// The name of the unit that holds code outside every function and constant.
pub const MODULE: &str = "module";
const JOINING_MACROS: [&str; 2] = ["concat", "concatcp"];
const QUERY_FILE_MACRO: &str = "query_file";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitKind {
    Function,
    /// A `const`, a `static` or a `macro_rules!`.
    Constant,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Body {
    Inline(String),
    /// A file that `include_str!` names, relative to the source file.
    BesideSource(String),
    /// A file that `sqlx::query_file!` names, relative to the crate.
    InCrate(String),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Text {
    pub line: usize,
    pub body: Body,
}

#[derive(Debug)]
pub struct Unit {
    pub kind: UnitKind,
    pub name: String,
    /// Every identifier in the body, which is how a function uses a constant.
    pub mentions: BTreeSet<String>,
    pub texts: Vec<Text>,
}

#[derive(Debug, Default)]
pub struct Source {
    pub units: Vec<Unit>,
    /// Files that only a test build compiles, relative to the directory of this file. An entry
    /// covers `<entry>.rs` and everything below `<entry>/`, or is itself a `.rs` file.
    pub test_modules: Vec<PathBuf>,
    pub is_test_only: bool,
}

/// The state of the test a register entry names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestState {
    Runs,
    IgnoredWithoutReason,
    NotATest,
    Missing,
}

pub fn read(path: &Path, text: &str) -> Result<Source, LexError> {
    let tokens = trees(text.parse()?);
    let mut source = Source {
        is_test_only: starts_as_test(&tokens),
        ..Source::default()
    };
    let module = source.open(UnitKind::Function, MODULE);
    Walk {
        source: &mut source,
        submodules: submodule_directory(path),
    }
    .visit(&tokens, module);
    Ok(source)
}

/// Looks for the test function `name`, also inside a macro such as `proptest!`.
pub fn test_state(text: &str, name: &str) -> Result<TestState, LexError> {
    Ok(find_test(&trees(text.parse()?), name).unwrap_or(TestState::Missing))
}

fn trees(stream: TokenStream) -> Vec<TokenTree> {
    stream.into_iter().collect()
}

fn find_test(tokens: &[TokenTree], name: &str) -> Option<TestState> {
    let mut is_test = false;
    let mut is_ignored = false;
    let mut rest = tokens;
    while let [first, following @ ..] = rest {
        rest = following;
        match (first, following) {
            (hash, [TokenTree::Group(attribute), after @ ..]) if is_punct(hash, '#') => {
                let attribute = trees(attribute.stream());
                is_test |= names_test(&attribute);
                is_ignored |= matches!(attribute.as_slice(), [only] if is_ident(only, "ignore"));
                rest = after;
            }
            (keyword, [TokenTree::Ident(function), ..]) if is_ident(keyword, "fn") => {
                if function == name {
                    return Some(match (is_test, is_ignored) {
                        (false, _) => TestState::NotATest,
                        (true, true) => TestState::IgnoredWithoutReason,
                        (true, false) => TestState::Runs,
                    });
                }
            }
            (TokenTree::Group(group), _) => {
                if let Some(found) = find_test(&trees(group.stream()), name) {
                    return Some(found);
                }
                if group.delimiter() == Delimiter::Brace {
                    (is_test, is_ignored) = (false, false);
                }
            }
            (semicolon, _) if is_punct(semicolon, ';') => (is_test, is_ignored) = (false, false),
            _ => {}
        }
    }
    None
}

/// Whether an attribute is `test`, `tokio::test(..)` or another path that ends in `test`.
fn names_test(attribute: &[TokenTree]) -> bool {
    let path = match attribute {
        [path @ .., TokenTree::Group(_)] => path,
        path => path,
    };
    path.last().is_some_and(|last| is_ident(last, "test"))
}

fn starts_as_test(tokens: &[TokenTree]) -> bool {
    tokens.windows(3).any(|window| match window {
        [hash, bang, group] => {
            is_punct(bang, '!') && is_test_attribute(&[hash.clone(), group.clone()])
        }
        _ => false,
    })
}

/// Where `mod name;` looks for its file, relative to the directory of the source file.
fn submodule_directory(path: &Path) -> PathBuf {
    match path.file_stem().and_then(|stem| stem.to_str()) {
        Some("mod" | "lib" | "main") | None => PathBuf::new(),
        Some(stem) => PathBuf::from(stem),
    }
}

impl Source {
    fn open(&mut self, kind: UnitKind, name: &str) -> usize {
        self.units.push(Unit {
            kind,
            name: name.to_owned(),
            mentions: BTreeSet::new(),
            texts: Vec::new(),
        });
        self.units.len() - 1
    }
}

struct Walk<'a> {
    source: &'a mut Source,
    submodules: PathBuf,
}

impl Walk<'_> {
    fn visit(&mut self, tokens: &[TokenTree], unit: usize) {
        let mut rest = tokens;
        let mut declared_path = None;
        while let [first, following @ ..] = rest {
            if let [bang, TokenTree::Group(_), after @ ..] = following
                && is_punct(first, '#')
                && is_punct(bang, '!')
            {
                rest = after;
                continue;
            }
            if is_punct(first, '#')
                && let [TokenTree::Group(attribute), after @ ..] = following
            {
                let is_test = is_test_attribute(rest) || names_test(&trees(attribute.stream()));
                declared_path = path_attribute(attribute.stream()).or(declared_path);
                rest = after;
                if is_test {
                    rest = after_item(after);
                    let item = after.len() - rest.len();
                    self.test_module(after.get(..item).unwrap_or_default(), declared_path.take());
                }
                continue;
            }
            if !matches!(first, TokenTree::Ident(_) | TokenTree::Punct(_)) || is_punct(first, ';') {
                declared_path = None;
            }
            rest = self
                .declaration(rest)
                .or_else(|| self.text(rest, unit))
                .unwrap_or_else(|| {
                    self.other(first, unit);
                    following
                });
        }
    }

    fn test_module(&mut self, item: &[TokenTree], declared_path: Option<PathBuf>) {
        let declared_path = item
            .windows(2)
            .find_map(|window| match window {
                [hash, TokenTree::Group(attribute)] if is_punct(hash, '#') => {
                    path_attribute(attribute.stream())
                }
                _ => None,
            })
            .or(declared_path);
        if let [.., keyword, TokenTree::Ident(name), end] = item
            && is_ident(keyword, "mod")
            && is_punct(end, ';')
        {
            let file = declared_path.unwrap_or_else(|| self.submodules.join(name.to_string()));
            self.source.test_modules.push(file);
        }
    }

    /// Opens a unit for a function, constant or macro that starts here. An import is no use.
    fn declaration<'t>(&mut self, tokens: &'t [TokenTree]) -> Option<&'t [TokenTree]> {
        match tokens {
            [keyword, import @ ..] if is_ident(keyword, "use") => {
                let end = import.iter().position(|token| is_punct(token, ';'))?;
                import.get(end..)
            }
            [keyword, TokenTree::Ident(name), signature @ ..] if is_ident(keyword, "fn") => {
                let rest = after_item(signature);
                let item = signature.get(..signature.len() - rest.len())?;
                if let [.., TokenTree::Group(body)] = item {
                    let unit = self.source.open(UnitKind::Function, &name.to_string());
                    self.visit(&trees(body.stream()), unit);
                }
                Some(rest)
            }
            [keyword, TokenTree::Ident(name), colon, declaration @ ..]
                if (is_ident(keyword, "const") || is_ident(keyword, "static"))
                    && is_punct(colon, ':') =>
            {
                let end = declaration.iter().position(|token| is_punct(token, ';'))?;
                let (declaration, rest) = declaration.split_at_checked(end)?;
                let unit = self.source.open(UnitKind::Constant, &name.to_string());
                let value = declaration.iter().position(|token| is_punct(token, '='));
                self.visit(declaration.get(value.unwrap_or(end)..)?, unit);
                Some(rest)
            }
            [
                keyword,
                bang,
                TokenTree::Ident(name),
                TokenTree::Group(body),
                rest @ ..,
            ] if is_ident(keyword, "macro_rules") && is_punct(bang, '!') => {
                let unit = self.source.open(UnitKind::Constant, &name.to_string());
                self.visit(&trees(body.stream()), unit);
                Some(rest)
            }
            _ => None,
        }
    }

    /// Records the string that starts here, as one literal or as a macro that joins several.
    fn text<'t>(&mut self, tokens: &'t [TokenTree], unit: usize) -> Option<&'t [TokenTree]> {
        let line = tokens.first()?.span().start().line;
        let (body, rest) = match tokens {
            [
                TokenTree::Ident(name),
                bang,
                TokenTree::Group(arguments),
                rest @ ..,
            ] if is_punct(bang, '!') => (
                macro_text(&name.to_string(), &trees(arguments.stream()))?,
                rest,
            ),
            _ => {
                let (text, rest) = joined_literals(tokens)?;
                (Body::Inline(text), rest)
            }
        };
        let opened = self.source.units.get_mut(unit)?;
        if let Body::Inline(text) = &body
            && let Ok(placeholder) = PLACEHOLDER.as_ref()
        {
            opened.mentions.extend(
                placeholder
                    .captures_iter(text)
                    .map(|captures| captures[1].to_owned()),
            );
        }
        opened.texts.push(Text { line, body });
        if let [TokenTree::Ident(_), _, TokenTree::Group(arguments), ..] = tokens {
            let arguments = trees(arguments.stream());
            let first = arguments.iter().position(|token| is_punct(token, ','));
            self.visit(
                arguments
                    .get(first.unwrap_or(arguments.len())..)
                    .filter(|_| !is_joining_macro(tokens))
                    .unwrap_or_default(),
                unit,
            );
        }
        Some(rest)
    }

    fn other(&mut self, token: &TokenTree, unit: usize) {
        match token {
            TokenTree::Group(group) => self.visit(&trees(group.stream()), unit),
            TokenTree::Ident(name) => {
                if let Some(unit) = self.source.units.get_mut(unit) {
                    unit.mentions.insert(name.to_string());
                }
            }
            TokenTree::Punct(_) | TokenTree::Literal(_) => {}
        }
    }
}

/// The file of `#[path = "file.rs"]`.
fn path_attribute(attribute: TokenStream) -> Option<PathBuf> {
    match trees(attribute).as_slice() {
        [name, equals, TokenTree::Literal(file)]
            if is_ident(name, "path") && is_punct(equals, '=') =>
        {
            string_literal(&file.to_string()).map(PathBuf::from)
        }
        _ => None,
    }
}

fn is_joining_macro(tokens: &[TokenTree]) -> bool {
    matches!(tokens.first(), Some(TokenTree::Ident(name))
        if JOINING_MACROS.iter().any(|joining| name == joining))
}

fn macro_text(name: &str, arguments: &[TokenTree]) -> Option<Body> {
    if JOINING_MACROS.contains(&name) {
        return joined_arguments(arguments).map(Body::Inline);
    }
    if name == "format" {
        return formatted(arguments).map(Body::Inline);
    }
    let file = arguments.iter().find_map(|token| match token {
        TokenTree::Literal(literal) => string_literal(&literal.to_string()),
        _ => None,
    });
    let file = file.filter(|file| Path::new(file).extension().is_some_and(|it| it == "sql"))?;
    if name == "include_str" {
        Some(Body::BesideSource(file))
    } else if name.starts_with(QUERY_FILE_MACRO) {
        Some(Body::InCrate(file))
    } else {
        None
    }
}

fn arguments(tokens: &[TokenTree]) -> impl Iterator<Item = &[TokenTree]> {
    tokens
        .split(|token| is_punct(token, ','))
        .filter(|argument| !argument.is_empty())
}

fn joined_arguments(tokens: &[TokenTree]) -> Option<String> {
    let parts: Vec<String> = arguments(tokens).map(argument_text).collect();
    (!parts.is_empty()).then(|| parts.concat())
}

/// The text of one `concat!` argument. An expression this reader does not know becomes `{}`.
fn argument_text(argument: &[TokenTree]) -> String {
    match argument {
        [TokenTree::Literal(literal)] => {
            let written = literal.to_string();
            string_literal(&written).unwrap_or(written)
        }
        [.., TokenTree::Ident(name), bang, TokenTree::Group(nested)] if is_punct(bang, '!') => {
            if JOINING_MACROS.iter().any(|joining| name == joining) {
                joined_arguments(&trees(nested.stream())).unwrap_or_default()
            } else {
                format!("{{{name}}}")
            }
        }
        [.., TokenTree::Ident(name)] => format!("{{{name}}}"),
        _ => "{}".to_owned(),
    }
}

/// The format string with each `{}` replaced by the constant or variable passed for it.
fn formatted(tokens: &[TokenTree]) -> Option<String> {
    let mut arguments = arguments(tokens);
    let (template, _) = joined_literals(arguments.next()?)?;
    let mut parts = template.split("{}");
    let mut text = parts.next()?.to_owned();
    for part in parts {
        text.push_str(
            &arguments
                .next()
                .map_or_else(|| "{}".to_owned(), argument_text),
        );
        text.push_str(part);
    }
    Some(text)
}

/// One string literal, or several with `+` between them as `sqlx::query!` accepts.
fn joined_literals(tokens: &[TokenTree]) -> Option<(String, &[TokenTree])> {
    let [TokenTree::Literal(first), rest @ ..] = tokens else {
        return None;
    };
    let mut text = string_literal(&first.to_string())?;
    let mut rest = rest;
    while let [plus, TokenTree::Literal(next), after @ ..] = rest
        && is_punct(plus, '+')
        && let Some(next) = string_literal(&next.to_string())
    {
        text.push_str(&next);
        rest = after;
    }
    Some((text, rest))
}

/// The value of a plain or raw string literal.
fn string_literal(literal: &str) -> Option<String> {
    if let Some(raw) = literal.strip_prefix('r') {
        let raw = raw.trim_matches('#');
        return raw.strip_prefix('"')?.strip_suffix('"').map(str::to_owned);
    }
    literal.strip_prefix('"')?.strip_suffix('"').map(unescaped)
}

fn unescaped(text: &str) -> String {
    let mut value = String::with_capacity(text.len());
    let mut rest = text.chars();
    while let Some(character) = rest.next() {
        if character != '\\' {
            value.push(character);
            continue;
        }
        match rest.next() {
            Some('\n' | '\r') => {
                rest = rest.as_str().trim_start().chars();
            }
            Some('n' | 'r' | 't') => value.push(' '),
            Some(escaped) => value.push(escaped),
            None => {}
        }
    }
    value
}
