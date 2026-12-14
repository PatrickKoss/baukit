//! App store rules on `[store]`: Apple's required-reason API codes and the account deletion link
//! that Apple 5.1.1(v) and Google Play ask of an app with accounts.

use std::collections::BTreeSet;

use super::model::{Inventory, StorePurpose};

/// Apple's required-reason API categories with the reason codes Apple accepts for each.
const REQUIRED_REASONS: [(&str, &[&str]); 5] = [
    (
        "NSPrivacyAccessedAPICategoryFileTimestamp",
        &["DDA9.1", "C617.1", "3B52.1", "0A2A.1"],
    ),
    (
        "NSPrivacyAccessedAPICategorySystemBootTime",
        &["35F9.1", "8FFB.1", "3D61.1"],
    ),
    (
        "NSPrivacyAccessedAPICategoryDiskSpace",
        &["85F4.1", "E174.1", "7D9E.1", "B728.1"],
    ),
    (
        "NSPrivacyAccessedAPICategoryActiveKeyboards",
        &["3EC4.1", "54BD.1"],
    ),
    (
        "NSPrivacyAccessedAPICategoryUserDefaults",
        &["CA92.1", "1C8F.1", "C56D.1", "AC6B.1"],
    ),
];

const HTTPS: &str = "https://";

/// Problems with `[store].accessed_apis`: unknown categories, unknown or missing reasons, and
/// categories listed twice.
#[must_use]
pub fn accessed_api_problems(inventory: &Inventory) -> Vec<String> {
    let mut problems = Vec::new();
    let mut seen = BTreeSet::new();
    for api in &inventory.store.accessed_apis {
        if !seen.insert(api.category.as_str()) {
            problems.push(format!(
                "[store] lists `{}` twice; merge its reasons into one entry",
                api.category
            ));
        }
        let Some((_, allowed)) = REQUIRED_REASONS
            .iter()
            .find(|(category, _)| *category == api.category)
        else {
            problems.push(format!(
                "[store] names `{}`, which is not an Apple required-reason API category",
                api.category
            ));
            continue;
        };
        if api.reasons.is_empty() {
            problems.push(format!(
                "[store] `{}` needs at least one reason",
                api.category
            ));
        }
        for reason in &api.reasons {
            if !allowed.contains(&reason.as_str()) {
                problems.push(format!(
                    "[store] reason `{reason}` is not valid for `{}`; use one of {}",
                    api.category,
                    allowed.join(", ")
                ));
            }
        }
    }
    problems
}

/// The remark behind the host in the link `baukit new` writes.
const TEMPLATE_REMARK: &str = " (replace ";

/// Domains and top-level domains that RFC 2606 and RFC 6761 reserve, so no user can open them.
const RESERVED_DOMAINS: [&str; 7] = [
    "example.com",
    "example.net",
    "example.org",
    "example",
    "test",
    "invalid",
    "localhost",
];

/// An app that creates accounts must offer deletion inside the app and on the web, so the
/// inventory of a mobile product with an account purpose needs an `https://` deletion link on a
/// public host name. The link `baukit new` wrote is a problem only once the product is `live`.
#[must_use]
pub fn account_deletion_problems(inventory: &Inventory, live: bool) -> Vec<String> {
    let url = inventory.store.account_deletion_url.as_str();
    if !has_accounts(inventory) {
        return Vec::new();
    }
    let Some(host) = https_host(url) else {
        return vec![
            "[store] account_deletion_url must be an https:// page where a user deletes their account without the app (Google Play account deletion link)"
                .to_owned(),
        ];
    };
    if is_public_name(&host) || (is_template_link(url) && !live) {
        return Vec::new();
    }
    vec![format!(
        "[store] account_deletion_url names `{host}`, a reserved name or an IP address that no user reaches; use the public host of the deletion page"
    )]
}

/// Reminds a product that is not `live` of the link `baukit new` wrote.
#[must_use]
pub fn account_deletion_notes(inventory: &Inventory, live: bool) -> Vec<String> {
    let url = inventory.store.account_deletion_url.as_str();
    let unreplaced =
        is_template_link(url) && https_host(url).is_some_and(|host| !is_public_name(&host));
    if live || !unreplaced || !has_accounts(inventory) {
        return Vec::new();
    }
    vec![
        "[store] account_deletion_url still holds the link of the template; set the public deletion page before a store submission. The check fails on it once baukit.toml sets `[release] live = true`"
            .to_owned(),
    ]
}

fn has_accounts(inventory: &Inventory) -> bool {
    inventory
        .purposes
        .values()
        .any(|purpose| purpose.store == StorePurpose::AccountManagement)
}

fn is_template_link(url: &str) -> bool {
    url.contains(TEMPLATE_REMARK)
}

/// The host of an `https://` URL in lower case, without user, port and trailing dot. An IPv6
/// address keeps its brackets.
fn https_host(url: &str) -> Option<String> {
    let authority = url
        .strip_prefix(HTTPS)?
        .split(['/', '?', '#', '\\'])
        .next()?;
    let host_and_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = match host_and_port.split_once(']') {
        Some((address, _)) => format!("{address}]"),
        None => host_and_port.split(':').next()?.to_owned(),
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

fn is_public_name(host: &str) -> bool {
    let reserved = RESERVED_DOMAINS.iter().any(|domain| {
        host.strip_suffix(domain)
            .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
    });
    !reserved && !is_ip_address(host)
}

/// Browsers read a host as IPv4 when its last label is a number, also in short and hex forms.
fn is_ip_address(host: &str) -> bool {
    let last = host.rsplit('.').next().unwrap_or(host);
    let hex = last
        .strip_prefix("0x")
        .is_some_and(|digits| digits.chars().all(|digit| digit.is_ascii_hexdigit()));
    host.starts_with('[') || hex || last.chars().all(|digit| digit.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = r#"
[processing]
controller = "Example GmbH"
contact = "privacy@example.com"
data_subjects = "users"
"#;

    fn inventory(rest: &str) -> anyhow::Result<Inventory> {
        Ok(toml::from_str(&format!("{BASE}{rest}"))?)
    }

    #[test]
    fn known_categories_with_their_reasons_pass() -> anyhow::Result<()> {
        let found = accessed_api_problems(&inventory(
            r#"
[store]
accessed_apis = [
  { category = "NSPrivacyAccessedAPICategoryUserDefaults", reasons = ["CA92.1"] },
  { category = "NSPrivacyAccessedAPICategoryDiskSpace", reasons = ["E174.1", "85F4.1"] },
]
"#,
        )?);
        assert!(found.is_empty(), "{found:?}");
        Ok(())
    }

    #[test]
    fn a_reason_from_another_category_fails() -> anyhow::Result<()> {
        let found = accessed_api_problems(&inventory(
            r#"
[store]
accessed_apis = [{ category = "NSPrivacyAccessedAPICategoryUserDefaults", reasons = ["35F9.1"] }]
"#,
        )?);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("reason `35F9.1` is not valid"));
        Ok(())
    }

    #[test]
    fn unknown_empty_and_duplicate_entries_fail() -> anyhow::Result<()> {
        let found = accessed_api_problems(&inventory(
            r#"
[store]
accessed_apis = [
  { category = "NSPrivacyAccessedAPICategoryCamera", reasons = ["CA92.1"] },
  { category = "NSPrivacyAccessedAPICategoryFileTimestamp", reasons = [] },
  { category = "NSPrivacyAccessedAPICategoryFileTimestamp", reasons = ["C617.1"] },
]
"#,
        )?);
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(found[0].contains("not an Apple required-reason API category"));
        assert!(found[1].contains("needs at least one reason"));
        assert!(found[2].contains("twice"));
        Ok(())
    }

    const ACCOUNTS: &str = r#"
[purposes.account]
description = "Sign users in."
store = "account-management"
"#;

    #[test]
    fn an_account_product_without_a_deletion_link_fails() -> anyhow::Result<()> {
        for store in [
            "",
            "[store]\naccount_deletion_url = \"http://example.com/delete\"\n",
        ] {
            let found =
                account_deletion_problems(&inventory(&format!("{ACCOUNTS}{store}"))?, false);
            assert_eq!(found.len(), 1, "{store}: {found:?}");
            assert!(found[0].contains("account_deletion_url"));
        }
        Ok(())
    }

    fn linked(url: &str) -> anyhow::Result<Inventory> {
        inventory(&format!(
            "{ACCOUNTS}[store]\naccount_deletion_url = \"{url}\"\n"
        ))
    }

    #[test]
    fn a_public_deletion_link_or_no_accounts_passes() -> anyhow::Result<()> {
        for url in [
            "https://app.acme.io/?page=delete-profile",
            "https://acme.io:8443/delete",
            "https://myexample.com/delete",
            "https://example.com.acme.io/delete",
            "https://latest/delete",
            "https://1.acme.io/?next=https://example.com",
        ] {
            assert!(
                account_deletion_problems(&linked(url)?, true).is_empty(),
                "{url}"
            );
        }
        let no_accounts = inventory(
            "[purposes.service]\ndescription = \"Run it.\"\nstore = \"app-functionality\"\n",
        )?;
        assert!(account_deletion_problems(&no_accounts, true).is_empty());
        Ok(())
    }

    #[test]
    fn a_reserved_host_or_an_ip_address_fails() -> anyhow::Result<()> {
        for host in [
            "example.com",
            "EXAMPLE.com.",
            "www.example.net",
            "user@example.org:443",
            "shop.example",
            "shop.test",
            "shop.invalid",
            "shop.localhost",
            "localhost:3000",
            "127.0.0.1",
            "203.0.113.7:8443",
            "2130706433",
            "0x7f.0x1",
            "[::1]:8443",
        ] {
            for path in ["", "/delete", "?page=delete-profile"] {
                let url = format!("https://{host}{path}");
                let found = account_deletion_problems(&linked(&url)?, false);
                assert_eq!(found.len(), 1, "{url}: {found:?}");
                assert!(found[0].contains("no user reaches"), "{found:?}");
            }
        }
        Ok(())
    }

    #[test]
    fn the_template_link_is_a_note_until_the_product_is_live() -> anyhow::Result<()> {
        let template = linked(
            "https://example.com/?page=delete-profile (replace example.com with the web app origin)",
        )?;
        assert!(account_deletion_problems(&template, false).is_empty());
        assert_eq!(account_deletion_notes(&template, false).len(), 1);
        assert_eq!(account_deletion_problems(&template, true).len(), 1);
        assert!(account_deletion_notes(&template, true).is_empty());
        assert!(account_deletion_notes(&linked("https://acme.io/delete")?, false).is_empty());
        Ok(())
    }
}
