//! Token patterns that several rules look for in Rust source.

use proc_macro2::{Delimiter, Group, TokenTree};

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
