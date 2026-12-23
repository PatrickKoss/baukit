//! Files below `src/` that a build script reads or writes. Cargo compiles none of them by itself.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use anyhow::Result;
use proc_macro2::{TokenStream, TokenTree};

use super::{
    SOURCES,
    modules::{Compiled, WILDCARDS},
    targets::Package,
};
use crate::check::{rust_tokens::string_literal, walk};

/// The files and directories below `src/` that a string in the build script names, such as
/// `"src/schema.rs"` or `"cargo:rerun-if-changed=src/queries"`.
pub(super) fn named_paths(package: &Package) -> Result<BTreeSet<PathBuf>> {
    let mut named = BTreeSet::new();
    for file in Compiled::read(&package.build_scripts)?.files {
        let tokens = walk::read_text(&file)?.and_then(|text| text.parse::<TokenStream>().ok());
        for text in tokens.map(strings).unwrap_or_default() {
            named.extend(below_sources(&text).map(|path| package.sources.join(path)));
        }
    }
    Ok(named)
}

fn strings(tokens: TokenStream) -> Vec<String> {
    tokens
        .into_iter()
        .flat_map(|token| match token {
            TokenTree::Group(group) => strings(group.stream()),
            TokenTree::Literal(literal) => {
                string_literal(&literal.to_string()).into_iter().collect()
            }
            _ => Vec::new(),
        })
        .collect()
}

fn below_sources(text: &str) -> Option<PathBuf> {
    let mut parts = text.split(['/', '=']);
    parts.find(|part| *part == SOURCES)?;
    let path: PathBuf = parts
        .take_while(|part| !part.contains(WILDCARDS))
        .map(Path::new)
        .collect();
    (path != Path::new("")).then_some(path)
}
