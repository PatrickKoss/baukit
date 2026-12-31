//! Finds the egress clients whose destination name the check cannot read.

use std::path::Path;

use anyhow::Result;
use proc_macro2::LexError;

use super::NAME;
use crate::{
    check::Finding,
    compliance::inventory::{
        egress_clients::{self, EgressCall},
        product::{BACKEND, EGRESS_CLIENTS, relative, rust_sources},
    },
};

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

fn unreadable_names(source: &str) -> Result<Vec<EgressCall>, LexError> {
    Ok(egress_clients::calls(source)?
        .into_iter()
        .filter(|call| call.name.is_none())
        .collect())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::super::DataInventory;
    use super::*;
    use crate::check::{CheckConfig, CheckContext, CheckOptions, Rule};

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

    #[test]
    fn unreadable_source_still_produces_finding_with_file_name() -> Result<()> {
        let root = TempDir::new()?;
        let src = root.path().join("backend/crates/app/src");
        fs::create_dir_all(&src)?;
        fs::write(
            src.join("broken.rs"),
            "fn a() { GuardedClient::new(\"unterminated",
        )?;
        let config = CheckConfig::default();
        let context = CheckContext {
            root: root.path(),
            config: &config,
            options: CheckOptions::default(),
        };
        let found = DataInventory.run(&context)?;
        assert!(
            found.iter().any(|finding| {
                finding.path.as_deref() == Some("backend/crates/app/src/broken.rs")
                    && finding
                        .message
                        .contains("cannot read the egress clients of this file")
            }),
            "{found:?}"
        );
        Ok(())
    }
}
