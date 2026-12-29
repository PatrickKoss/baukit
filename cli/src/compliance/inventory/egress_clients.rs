//! Finds `baukit-egress` client constructor calls in Rust source outside test code.

use proc_macro2::{Delimiter, Group, LexError, TokenStream, TokenTree};

use super::product::EGRESS_CLIENTS;

const CONSTRUCTORS: [&str; 2] = ["new", "with_resolver"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressCall {
    pub line: usize,
    pub constructor: String,
    pub name: Option<String>,
}

/// Every constructor call of [`EGRESS_CLIENTS`] outside `#[cfg(test)]` items.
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

fn is_test_attribute(tokens: &[TokenTree]) -> bool {
    let [hash, TokenTree::Group(attribute), ..] = tokens else {
        return false;
    };
    let attribute: Vec<TokenTree> = attribute.stream().into_iter().collect();
    let [name, TokenTree::Group(condition)] = attribute.as_slice() else {
        return false;
    };
    is_punct(hash, '#') && is_ident(name, "cfg") && requires_test(condition)
}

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

fn after_item(mut tokens: &[TokenTree]) -> &[TokenTree] {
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

fn is_punct(token: &TokenTree, character: char) -> bool {
    matches!(token, TokenTree::Punct(punct) if punct.as_char() == character)
}

fn is_ident(token: &TokenTree, name: &str) -> bool {
    matches!(token, TokenTree::Ident(ident) if ident == name)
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
