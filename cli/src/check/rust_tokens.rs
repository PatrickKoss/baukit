//! Token patterns that several rules look for in Rust source.

use std::path::PathBuf;

use proc_macro2::{Delimiter, Group, TokenStream, TokenTree};

/// Whether `#[cfg(test)]` or `#[cfg(all(test, ..))]` starts here.
pub fn is_test_attribute(tokens: &[TokenTree]) -> bool {
    let [hash, TokenTree::Group(attribute), ..] = tokens else {
        return false;
    };
    let attribute: Vec<TokenTree> = attribute.stream().into_iter().collect();
    let [name, TokenTree::Group(condition)] = attribute.as_slice() else {
        return false;
    };
    is_punct(hash, '#') && is_ident(name, "cfg") && requires_test(condition)
}

/// Whether a `cfg` condition is `test` or `all(..)` over it.
fn requires_test(condition: &Group) -> bool {
    let tokens: Vec<TokenTree> = condition.stream().into_iter().collect();
    match tokens.as_slice() {
        [all, TokenTree::Group(conditions)] if is_ident(all, "all") => conditions
            .stream()
            .into_iter()
            .any(|token| is_ident(&token, "test")),
        [test] => is_ident(test, "test"),
        _ => false,
    }
}

/// The tokens after the item that starts here, which ends at its `;` or its body.
pub fn after_item(mut tokens: &[TokenTree]) -> &[TokenTree] {
    while let [first, following @ ..] = tokens {
        tokens = following;
        let is_body =
            matches!(first, TokenTree::Group(group) if group.delimiter() == Delimiter::Brace);
        if is_body || is_punct(first, ';') {
            break;
        }
    }
    tokens
}

pub fn is_punct(token: &TokenTree, character: char) -> bool {
    matches!(token, TokenTree::Punct(punct) if punct.as_char() == character)
}

pub fn is_ident(token: &TokenTree, name: &str) -> bool {
    matches!(token, TokenTree::Ident(ident) if ident == name)
}

/// The file of `#[path = "file.rs"]`.
pub fn path_attribute(attribute: TokenStream) -> Option<PathBuf> {
    match attribute.into_iter().collect::<Vec<_>>().as_slice() {
        [name, equals, TokenTree::Literal(file)]
            if is_ident(name, "path") && is_punct(equals, '=') =>
        {
            string_literal(&file.to_string()).map(PathBuf::from)
        }
        _ => None,
    }
}

/// The value of a plain or raw string literal.
pub fn string_literal(literal: &str) -> Option<String> {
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
