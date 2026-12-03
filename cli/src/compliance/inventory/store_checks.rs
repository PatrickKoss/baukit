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

/// An app that creates accounts must offer deletion inside the app and on the web, so the
/// inventory of a mobile product with an account purpose needs an `https://` deletion link.
#[must_use]
pub fn account_deletion_problems(inventory: &Inventory) -> Vec<String> {
    let has_accounts = inventory
        .purposes
        .values()
        .any(|purpose| purpose.store == StorePurpose::AccountManagement);
    if !has_accounts || inventory.store.account_deletion_url.starts_with(HTTPS) {
        return Vec::new();
    }
    vec![
        "[store] account_deletion_url must be an https:// page where a user deletes their account without the app (Google Play account deletion link)"
            .to_owned(),
    ]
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
            let found = account_deletion_problems(&inventory(&format!("{ACCOUNTS}{store}"))?);
            assert_eq!(found.len(), 1, "{store}: {found:?}");
            assert!(found[0].contains("account_deletion_url"));
        }
        Ok(())
    }

    #[test]
    fn an_https_deletion_link_or_no_accounts_passes() -> anyhow::Result<()> {
        let linked = inventory(&format!(
            "{ACCOUNTS}[store]\naccount_deletion_url = \"https://example.com/?page=delete-profile\"\n"
        ))?;
        assert!(account_deletion_problems(&linked).is_empty());
        let no_accounts = inventory(
            "[purposes.service]\ndescription = \"Run it.\"\nstore = \"app-functionality\"\n",
        )?;
        assert!(account_deletion_problems(&no_accounts).is_empty());
        Ok(())
    }
}
