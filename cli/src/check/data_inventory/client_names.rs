//! Finds the egress clients whose destination name the check cannot read.

use std::path::Path;

use anyhow::Result;
use proc_macro2::{Delimiter, LexError, TokenStream, TokenTree};

use super::NAME;
use crate::{
    check::{
        Finding,
        rust_tokens::{after_item, is_punct, is_test_attribute},
    },
    compliance::inventory::product::{BACKEND, EGRESS_CLIENTS, relative, rust_sources},
};

const CONSTRUCTORS: [&str; 2] = ["new", "with_resolver"];

#[derive(Debug, PartialEq, Eq)]
struct UnreadableName {
    line: usize,
    constructor: String,
}

pub(super) fn findings(root: &Path) -> Result<Vec<Finding>> {
    let mut findings = Vec::new();
    for (path, text) in rust_sources(&root.join(BACKEND))? {
        if !EGRESS_CLIENTS.iter().any(|client| text.contains(client)) {
            continue;
        }
        let path = relative(root, &path);
        match unreadable_names(&text) {
            Ok(names) => findings.extend(names.into_iter().map(|name| {
                Finding::error(
                    NAME,
                    &path,
                    format!(
                        "the destination name of `{}` is not a string literal, so no check can compare it with [egress]; build the options in the helper and write the name where the client is made",
                        name.constructor
                    ),
                )
                .at_line(name.line)
            })),
            Err(error) => findings.push(Finding::error(
                NAME,
                &path,
                format!("cannot read the egress clients of this file: {error}"),
            )),
        }
    }
    Ok(findings)
}

fn unreadable_names(source: &str) -> Result<Vec<UnreadableName>, LexError> {
    let mut found = Vec::new();
    visit(source.parse()?, &mut found);
    Ok(found)
}

fn visit(stream: TokenStream, found: &mut Vec<UnreadableName>) {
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
                if let Some((constructor, arguments)) = constructor(following)
                    && !names_a_literal(arguments)
                {
                    found.push(UnreadableName {
                        line: client.span().start().line,
                        constructor: format!("{client}::{constructor}"),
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

fn names_a_literal(arguments: &[TokenTree]) -> bool {
    let [TokenTree::Group(arguments), ..] = arguments else {
        return false;
    };
    if arguments.delimiter() != Delimiter::Parenthesis {
        return false;
    }
    let mut arguments = arguments.stream().into_iter();
    let is_text = matches!(arguments.next(), Some(TokenTree::Literal(name)) if name.to_string().starts_with('"'));
    is_text && arguments.next().is_none_or(|next| is_punct(&next, ','))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(source: &str) -> Result<Vec<usize>, LexError> {
        Ok(unreadable_names(source)?
            .into_iter()
            .map(|name| name.line)
            .collect())
    }

    #[test]
    fn a_literal_name_is_readable() -> Result<(), LexError> {
        for source in [
            "fn a() { GuardedClient::new(\"hub\", options) }",
            "fn a() { baukit_egress::GuardedConnector::with_resolver(\n    \"hub\",\n    resolver, options) }",
            "fn a() { GuardedClient::<Fixed>::with_resolver(\"hub\", resolver, options) }",
            "// GuardedClient::new(name, options)\nfn a() { client.new(name) }",
            "fn a(client: GuardedClient) { Other::new(name) }",
        ] {
            assert_eq!(lines(source)?, Vec::<usize>::new(), "{source}");
        }
        Ok(())
    }

    #[test]
    fn a_name_that_is_not_a_literal_has_its_line() -> Result<(), LexError> {
        for source in [
            "\nfn a() { GuardedClient::new(name, options) }",
            "\nfn a() { GuardedClient::new(NAME, options) }",
            "\nfn a() { GuardedClient::new(format!(\"hub-{n}\"), options) }",
            "\nfn a() { GuardedClient::new(\"hub\".to_owned() + n, options) }",
            "\nfn a() { GuardedGrpcChannel::new(name, options) }",
            "\nfn a() { GuardedClient::<Fixed<R>>::with_resolver(name, resolver, options) }",
            "\nfn a() { names.map(GuardedClient::new) }",
            "\nmacro_rules! a { ($n:expr) => { GuardedClient::new($n, options) } }",
        ] {
            assert_eq!(lines(source)?, [2], "{source}");
        }
        Ok(())
    }

    #[test]
    fn code_of_a_test_build_opens_no_destination() -> Result<(), LexError> {
        let source = "#[cfg(test)]\nmod tests { fn a() { GuardedClient::new(name, options) } }\nfn b() { GuardedClient::new(name, options) }";
        assert_eq!(lines(source)?, [3]);
        Ok(())
    }
}
