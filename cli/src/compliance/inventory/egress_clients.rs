//! Finds `baukit-egress` client constructor calls in Rust source outside test code.

use proc_macro2::{Delimiter, LexError, TokenStream, TokenTree};

use super::product::EGRESS_CLIENTS;
use crate::check::rust_tokens::{after_item, is_punct, is_test_attribute};

const CONSTRUCTORS: [&str; 2] = ["new", "with_resolver"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressCall {
    pub line: usize,
    pub constructor: String,
    pub name: Option<String>,
}

/// Every constructor call of a `baukit-egress` client outside `#[cfg(test)]` items.
///
/// # Errors
///
/// Returns `LexError` when `source` cannot be tokenized as Rust.
pub fn calls(source: &str) -> Result<Vec<EgressCall>, LexError> {
    let mut found = Vec::new();
    visit(source.parse()?, &mut found);
    Ok(found)
}

fn visit(stream: TokenStream, found: &mut Vec<EgressCall>) {
    let tokens: Vec<TokenTree> = stream.into_iter().collect();
    let mut rest = tokens.as_slice();
    while let [first, following @ ..] = rest {
        if is_test_attribute(rest) {
            rest = after_item(following);
            continue;
        }
        rest = following;
        match first {
            TokenTree::Group(group) => visit(group.stream(), found),
            TokenTree::Ident(client) if EGRESS_CLIENTS.iter().any(|name| client == name) => {
                if let Some((constructor, arguments)) = constructor(following) {
                    found.push(EgressCall {
                        line: client.span().start().line,
                        constructor: format!("{client}::{constructor}"),
                        name: literal_name(arguments),
                    });
                }
            }
            _ => {}
        }
    }
}

/// The constructor after a client type, `::new` or `::<R>::new`, and what follows it.
fn constructor(tokens: &[TokenTree]) -> Option<(String, &[TokenTree])> {
    let path = after_separator(tokens)?;
    let path = match path {
        [open, ..] if is_punct(open, '<') => after_separator(after_generics(path)?)?,
        path => path,
    };
    let [TokenTree::Ident(name), rest @ ..] = path else {
        return None;
    };
    CONSTRUCTORS
        .iter()
        .any(|constructor| name == constructor)
        .then(|| (name.to_string(), rest))
}

fn after_separator(tokens: &[TokenTree]) -> Option<&[TokenTree]> {
    match tokens {
        [first, second, rest @ ..] if is_punct(first, ':') && is_punct(second, ':') => Some(rest),
        _ => None,
    }
}

fn after_generics(tokens: &[TokenTree]) -> Option<&[TokenTree]> {
    let mut depth = 0_usize;
    for (index, token) in tokens.iter().enumerate() {
        if is_punct(token, '<') {
            depth += 1;
        } else if is_punct(token, '>') {
            depth = depth.checked_sub(1)?;
        }
        if depth == 0 {
            return tokens.get(index + 1..);
        }
    }
    None
}

fn literal_name(arguments: &[TokenTree]) -> Option<String> {
    let [TokenTree::Group(arguments), ..] = arguments else {
        return None;
    };
    if arguments.delimiter() != Delimiter::Parenthesis {
        return None;
    }
    let mut arguments = arguments.stream().into_iter();
    let Some(TokenTree::Literal(literal)) = arguments.next() else {
        return None;
    };
    let raw = literal.to_string();
    let value = raw.strip_prefix('"')?.strip_suffix('"')?;
    arguments
        .next()
        .is_none_or(|next| is_punct(&next, ','))
        .then(|| value.to_owned())
}
