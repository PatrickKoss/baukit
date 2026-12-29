//! `[test-programs.port-sets]`: the test programs that build the generated router with more than one
//! port set.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use anyhow::Result;
use proc_macro2::{Delimiter, TokenStream, TokenTree};

use super::{NAME, modules::Compiled, targets::Package};
use crate::check::{
    CONFIG_FILE, Finding, relative,
    rust_tokens::{is_ident, is_punct},
    walk,
};

const SETTING: &str = "[test-programs.port-sets]";
/// The trait of the generated `<app>-api` crate that names the adapters of the router.
const PORTS_TRAIT: &str = "ApiPorts";
const MAX_PORT_SETS: usize = 1;

pub(super) fn findings(
    root: &Path,
    packages: &[Package],
    accepted: &BTreeMap<String, String>,
) -> Result<Vec<Finding>> {
    let programs: BTreeSet<_> = packages
        .iter()
        .flat_map(|package| &package.test_roots)
        .collect();
    let mut crowded = BTreeMap::new();
    for program in programs {
        let sets = port_sets(root, program)?;
        if sets.len() > MAX_PORT_SETS {
            crowded.insert(relative(root, program), sets);
        }
    }
    let missing = crowded
        .iter()
        .filter(|(program, _)| !accepted.contains_key(*program))
        .map(|(program, sets)| {
            Finding::error(
                NAME,
                program,
                format!(
                    "has {} port sets: {}. The compiler checks every route again for each type that \
                     implements `{PORTS_TRAIT}`, so keep one and make each swapped fake a variant of \
                     the port's enum, or list the program in {SETTING} of {CONFIG_FILE} with a reason",
                    sets.len(),
                    sets.join(", ")
                ),
            )
        });
    let stale = accepted.iter().filter_map(|(program, reason)| {
        let problem = if reason.trim().is_empty() {
            "has no reason; say why one port set cannot serve its tests"
        } else if !crowded.contains_key(program) {
            "is no test program with more than one port set; remove the entry"
        } else {
            return None;
        };
        Some(Finding::error(
            NAME,
            CONFIG_FILE,
            format!("{SETTING} `{program}` {problem}"),
        ))
    });
    Ok(missing.chain(stale).collect())
}

/// `Type in file` for every implementation of the trait that `program` compiles.
fn port_sets(root: &Path, program: &Path) -> Result<Vec<String>> {
    let compiled = Compiled::read([&program.to_owned()])?;
    let mut sets = Vec::new();
    for file in &compiled.files {
        let Some(text) = walk::read_text(file)? else {
            continue;
        };
        if !text.contains(PORTS_TRAIT) {
            continue;
        }
        let Ok(tokens) = text.parse::<TokenStream>() else {
            continue;
        };
        let mut types = Vec::new();
        implementors(tokens, &mut types);
        sets.extend(
            types
                .iter()
                .map(|name| format!("`{name}` in {}", relative(root, file))),
        );
    }
    Ok(sets)
}

/// The types after `ApiPorts for`. Only an `impl` has the two words side by side.
fn implementors(tokens: TokenStream, types: &mut Vec<String>) {
    let tokens: Vec<TokenTree> = tokens.into_iter().collect();
    let mut rest = tokens.as_slice();
    while let [first, following @ ..] = rest {
        rest = following;
        if let TokenTree::Group(group) = first {
            implementors(group.stream(), types);
        }
        if let [keyword, implementor @ ..] = following
            && is_ident(first, PORTS_TRAIT)
            && is_ident(keyword, "for")
        {
            types.push(
                implementor
                    .iter()
                    .take_while(|token| !ends_type(token))
                    .map(ToString::to_string)
                    .collect(),
            );
        }
    }
}

fn ends_type(token: &TokenTree) -> bool {
    matches!(token, TokenTree::Group(group) if group.delimiter() == Delimiter::Brace)
        || is_ident(token, "where")
        || is_punct(token, ';')
}

#[cfg(test)]
#[path = "port_sets_tests.rs"]
mod tests;
