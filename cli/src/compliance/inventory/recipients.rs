//! The catalog of outside parties that `recipient_id` in a data inventory names.

use anyhow::{Context, Result};
use serde::Deserialize;

const CATALOG: &str = include_str!("recipients.toml");

/// A company or public service that products exchange data with.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KnownRecipient {
    /// The value `recipient_id` takes.
    pub id: String,
    pub name: String,
    /// What the recipient is for, such as `identity` or `billing`.
    pub group: String,
    /// Public host names. `*.` covers every subdomain.
    pub hosts: Vec<String>,
    /// The npm packages that send data from an app. A trailing `*` ends a prefix.
    #[serde(default)]
    pub packages: Vec<String>,
}

impl KnownRecipient {
    #[must_use]
    pub fn owns_host(&self, host: &str) -> bool {
        covers_host(&self.hosts, host)
    }

    #[must_use]
    pub fn owns_package(&self, package: &str) -> bool {
        self.packages
            .iter()
            .any(|pattern| match pattern.strip_suffix('*') {
                Some(prefix) => package.starts_with(prefix),
                None => package == pattern,
            })
    }
}

/// Whether one of `patterns`, a host name or `*.` and a domain, covers `host`.
pub(super) fn covers_host(patterns: &[String], host: &str) -> bool {
    patterns.iter().any(|pattern| {
        pattern == host
            || pattern
                .strip_prefix('*')
                .is_some_and(|suffix| host.len() > suffix.len() && host.ends_with(suffix))
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    recipient: Vec<KnownRecipient>,
}

/// Every known recipient, in catalog order.
///
/// # Errors
///
/// Returns an error when the embedded catalog does not parse.
pub fn known_recipients() -> Result<Vec<KnownRecipient>> {
    let catalog: Catalog =
        toml::from_str(CATALOG).context("failed to parse the catalog of recipients")?;
    Ok(catalog.recipient)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn ids_hosts_and_packages_belong_to_one_recipient_each() -> Result<()> {
        let mut seen = BTreeSet::new();
        for recipient in known_recipients()? {
            assert!(
                !recipient.name.is_empty() && !recipient.group.is_empty(),
                "{recipient:?}"
            );
            assert!(
                recipient.id.chars().all(|character| {
                    character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
                }),
                "{recipient:?}"
            );
            let keys = [&recipient.id]
                .into_iter()
                .chain(&recipient.hosts)
                .chain(&recipient.packages);
            for key in keys {
                assert!(seen.insert(key.clone()), "{key} is in the catalog twice");
            }
        }
        Ok(())
    }

    #[test]
    fn hosts_are_bare_public_names() -> Result<()> {
        for recipient in known_recipients()? {
            for host in &recipient.hosts {
                let name = host.strip_prefix("*.").unwrap_or(host);
                assert!(name.contains('.'), "{host}");
                assert!(!name.contains(['/', ':', '*', ' ']), "{host}");
                assert!(
                    ![".internal", ".local", ".test", ".example", ".ts.net"]
                        .iter()
                        .any(|private| name.ends_with(private)),
                    "{host}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn a_wildcard_covers_subdomains_only() {
        let patterns = ["*.example.com".to_owned(), "api.example.org".to_owned()];
        assert!(covers_host(&patterns, "eu.example.com"));
        assert!(covers_host(&patterns, "*.example.com"));
        assert!(covers_host(&patterns, "api.example.org"));
        for host in ["example.com", "badexample.com", "eu.example.org"] {
            assert!(!covers_host(&patterns, host), "{host}");
        }
    }
}
