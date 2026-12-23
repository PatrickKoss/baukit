//! App store disclosures derived from the inventory: the iOS privacy manifest and the Google Play
//! Data safety answers.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

use serde_json::{Value, json};

use super::{
    model::{Category, Erasure, Inventory, RecipientRole, StorePurpose},
    reports::{ReportData, disclosures},
};

/// Apple's collected data type for a category, or `None` when Apple has no matching type.
fn apple_type(category: Category) -> Option<&'static str> {
    Some(match category {
        Category::UserId => "NSPrivacyCollectedDataTypeUserID",
        Category::Name => "NSPrivacyCollectedDataTypeName",
        Category::Email => "NSPrivacyCollectedDataTypeEmailAddress",
        Category::Phone => "NSPrivacyCollectedDataTypePhoneNumber",
        Category::UserContent => "NSPrivacyCollectedDataTypeOtherUserContent",
        Category::DeviceId => "NSPrivacyCollectedDataTypeDeviceID",
        Category::Purchase => "NSPrivacyCollectedDataTypePurchaseHistory",
        Category::Location => "NSPrivacyCollectedDataTypePreciseLocation",
        Category::Health => "NSPrivacyCollectedDataTypeHealth",
        Category::Identifier
        | Category::Operational
        | Category::Pseudonymous
        | Category::Credential => return None,
    })
}

const fn apple_report_type(data: ReportData) -> &'static str {
    match data {
        ReportData::Crash => "NSPrivacyCollectedDataTypeCrashData",
        ReportData::Diagnostics => "NSPrivacyCollectedDataTypeOtherDiagnosticData",
    }
}

/// Apple files fraud prevention, account management and finding errors under app functionality:
/// <https://developer.apple.com/app-store/app-privacy-details/>, read on 2026-12-23.
fn apple_purpose(purpose: StorePurpose) -> &'static str {
    match purpose {
        StorePurpose::AppFunctionality
        | StorePurpose::AccountManagement
        | StorePurpose::FraudPrevention
        | StorePurpose::Diagnostics => "NSPrivacyCollectedDataTypePurposeAppFunctionality",
        StorePurpose::Analytics => "NSPrivacyCollectedDataTypePurposeAnalytics",
        StorePurpose::ProductPersonalization => {
            "NSPrivacyCollectedDataTypePurposeProductPersonalization"
        }
        StorePurpose::DeveloperAdvertising => {
            "NSPrivacyCollectedDataTypePurposeDeveloperAdvertising"
        }
        StorePurpose::ThirdPartyAdvertising => {
            "NSPrivacyCollectedDataTypePurposeThirdPartyAdvertising"
        }
        StorePurpose::DeveloperCommunications => "NSPrivacyCollectedDataTypePurposeOther",
    }
}

fn play_type(category: Category) -> Option<&'static str> {
    Some(match category {
        Category::UserId => "Personal info: User IDs",
        Category::Name => "Personal info: Name",
        Category::Email => "Personal info: Email address",
        Category::Phone => "Personal info: Phone number",
        Category::UserContent => "App activity: Other user-generated content",
        Category::DeviceId => "Device or other IDs: Device or other IDs",
        Category::Purchase => "Financial info: Purchase history",
        Category::Location => "Location: Precise location",
        Category::Health => "Health and fitness: Health info",
        Category::Identifier
        | Category::Operational
        | Category::Pseudonymous
        | Category::Credential => return None,
    })
}

const fn play_report_type(data: ReportData) -> &'static str {
    match data {
        ReportData::Crash => "App info and performance: Crash logs",
        ReportData::Diagnostics => "App info and performance: Diagnostics",
    }
}

/// Google files finding errors under analytics:
/// <https://support.google.com/googleplay/android-developer/answer/10787469>, read on 2026-12-23.
fn play_purpose(purpose: StorePurpose) -> &'static str {
    match purpose {
        StorePurpose::AppFunctionality => "App functionality",
        StorePurpose::Analytics | StorePurpose::Diagnostics => "Analytics",
        StorePurpose::ProductPersonalization => "Personalization",
        StorePurpose::DeveloperAdvertising | StorePurpose::ThirdPartyAdvertising => {
            "Advertising or marketing"
        }
        StorePurpose::FraudPrevention => "Fraud prevention, security, and compliance",
        StorePurpose::AccountManagement => "Account management",
        StorePurpose::DeveloperCommunications => "Developer communications",
    }
}

/// Personal categories with the store purposes they are collected for.
fn collected(inventory: &Inventory) -> BTreeMap<Category, BTreeSet<StorePurpose>> {
    let mut collected: BTreeMap<Category, BTreeSet<StorePurpose>> = BTreeMap::new();
    for column in inventory.columns() {
        if !column.personal {
            continue;
        }
        if let Some(purpose) = inventory.purposes.get(column.purpose) {
            collected
                .entry(column.category)
                .or_default()
                .insert(purpose.store);
        }
    }
    collected
}

/// The `ios.privacyManifests` object for Expo, as pretty JSON with a trailing newline.
///
/// # Errors
///
/// Returns an error if the JSON cannot be serialized.
pub fn expo_privacy_manifest(inventory: Option<&Inventory>) -> serde_json::Result<String> {
    let mut text = serde_json::to_string_pretty(&privacy_manifest(inventory))?;
    text.push('\n');
    Ok(text)
}

fn privacy_manifest(inventory: Option<&Inventory>) -> Value {
    let Some(inventory) = inventory else {
        return json!({
            "NSPrivacyAccessedAPITypes": [],
            "NSPrivacyCollectedDataTypes": [],
            "NSPrivacyTracking": false,
            "NSPrivacyTrackingDomains": [],
        });
    };
    let entry = |apple: &str, linked: bool, purposes: BTreeSet<StorePurpose>| {
        let purposes: BTreeSet<&str> = purposes.into_iter().map(apple_purpose).collect();
        json!({
            "NSPrivacyCollectedDataType": apple,
            "NSPrivacyCollectedDataTypeLinked": linked,
            "NSPrivacyCollectedDataTypeTracking": inventory.store.tracking,
            "NSPrivacyCollectedDataTypePurposes": purposes,
        })
    };
    let columns = collected(inventory)
        .into_iter()
        .filter_map(|(category, purposes)| Some(entry(apple_type(category)?, true, purposes)));
    let reports = disclosures(inventory)
        .into_iter()
        .map(|(data, answer)| entry(apple_report_type(data), answer.linked, answer.purposes));
    let types: Vec<Value> = columns.chain(reports).collect();
    let apis: Vec<Value> = inventory
        .store
        .accessed_apis
        .iter()
        .map(|api| {
            json!({
                "NSPrivacyAccessedAPIType": api.category,
                "NSPrivacyAccessedAPITypeReasons": api.reasons,
            })
        })
        .collect();
    json!({
        "NSPrivacyAccessedAPITypes": apis,
        "NSPrivacyCollectedDataTypes": types,
        "NSPrivacyTracking": inventory.store.tracking,
        "NSPrivacyTrackingDomains": [],
    })
}

/// The same manifest as an Apple property list (`PrivacyInfo.xcprivacy`).
#[must_use]
pub fn xcprivacy(inventory: Option<&Inventory>) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n",
    );
    plist_value(&privacy_manifest(inventory), 0, &mut out);
    out.push_str("</plist>\n");
    out
}

fn plist_value(value: &Value, depth: usize, out: &mut String) {
    let indent = "  ".repeat(depth);
    match value {
        Value::Object(map) => {
            let _ = writeln!(out, "{indent}<dict>");
            for (key, item) in map {
                let _ = writeln!(out, "{indent}  <key>{}</key>", escape(key));
                plist_value(item, depth + 1, out);
            }
            let _ = writeln!(out, "{indent}</dict>");
        }
        Value::Array(items) if items.is_empty() => {
            let _ = writeln!(out, "{indent}<array/>");
        }
        Value::Array(items) => {
            let _ = writeln!(out, "{indent}<array>");
            for item in items {
                plist_value(item, depth + 1, out);
            }
            let _ = writeln!(out, "{indent}</array>");
        }
        Value::Bool(flag) => {
            let _ = writeln!(out, "{indent}<{flag}/>");
        }
        Value::String(text) => {
            let _ = writeln!(out, "{indent}<string>{}</string>", escape(text));
        }
        Value::Number(number) => {
            let _ = writeln!(out, "{indent}<integer>{number}</integer>");
        }
        Value::Null => {}
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

struct PlayRow {
    data_type: &'static str,
    shared: bool,
    required: bool,
    purposes: BTreeSet<StorePurpose>,
}

/// Answers for the Google Play Console Data safety form, as Markdown.
#[must_use]
pub fn play_data_safety(inventory: &Inventory) -> String {
    let collected = collected(inventory);
    let shared: BTreeSet<Category> = inventory
        .egress
        .values()
        .filter(|destination| destination.role == RecipientRole::ThirdParty)
        .flat_map(|destination| destination.data.iter().copied())
        .collect();
    let deletes = inventory
        .tables
        .values()
        .any(|table| matches!(table.erasure, Some(Erasure::Delete { .. })));
    let columns = collected.into_iter().filter_map(|(category, purposes)| {
        Some(PlayRow {
            data_type: play_type(category)?,
            shared: shared.contains(&category),
            required: true,
            purposes,
        })
    });
    let reports = disclosures(inventory)
        .into_iter()
        .map(|(data, answer)| PlayRow {
            data_type: play_report_type(data),
            shared: false,
            required: answer.required,
            purposes: answer.purposes,
        });
    let rows: Vec<PlayRow> = columns.chain(reports).collect();
    let yes_no = |flag: bool| if flag { "Yes" } else { "No" };
    let mut out = String::from(
        "# Google Play Data safety answers\n\nGenerated by `baukit compliance render` from `data-inventory.toml`. Enter these answers in the Play Console under App content, Data safety.\n\n## Data collection and security\n\n",
    );
    let _ = writeln!(
        out,
        "- Does your app collect or share any of the required user data types? {}",
        yes_no(!rows.is_empty())
    );
    let _ = writeln!(
        out,
        "- Do you provide a way for users to request that their data is deleted? {}",
        yes_no(deletes)
    );
    if !inventory.store.account_deletion_url.production.is_empty() {
        let _ = writeln!(
            out,
            "- Account deletion URL: {}",
            inventory.store.account_deletion_url.production
        );
    }
    out.push_str("\n## Data types\n\n");
    if rows.is_empty() {
        out.push_str("The app collects none of the listed data types.\n");
        return out;
    }
    out.push_str("| Data type | Collected | Shared | Processed ephemerally | Required | Purposes |\n|---|---|---|---|---|---|\n");
    for row in rows {
        let purposes: BTreeSet<&str> = row.purposes.into_iter().map(play_purpose).collect();
        let _ = writeln!(
            out,
            "| {} | Yes | {} | No | {} | {} |",
            row.data_type,
            yes_no(row.shared),
            yes_no(row.required),
            purposes.into_iter().collect::<Vec<_>>().join(", ")
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const INVENTORY: &str = r#"
[processing]
controller = "Example GmbH"
contact = "privacy@example.com"
data_subjects = "users"

[purposes.service]
description = "Run the product."
store = "app-functionality"

[purposes.fraud]
description = "Stop abuse."
store = "fraud-prevention"

[tables.items]
purpose = "service"
retention = "until deleted"
legal_basis = "Art. 6(1)(b) GDPR"
erasure = { delete = "DELETE FROM items" }
export = { route = "GET /items" }
columns = { id = { category = "identifier", personal = false }, owner = { category = "user-id", personal = true, purpose = "fraud" }, body = { category = "user-content", personal = true }, secret = { category = "credential", personal = true } }

[egress.ads]
recipient = "Ads Inc."
role = "third-party"
purpose = "ads"
location = "US"
data = ["user-content"]

[store]
account_deletion_url = { testing = "https://testing.example.com/delete", production = "https://example.com/delete" }
accessed_apis = [{ category = "NSPrivacyAccessedAPICategoryUserDefaults", reasons = ["CA92.1"] }]
"#;

    fn inventory() -> anyhow::Result<Inventory> {
        Ok(toml::from_str(INVENTORY)?)
    }

    #[test]
    fn the_manifest_lists_personal_categories_apple_knows() -> anyhow::Result<()> {
        let manifest = privacy_manifest(Some(&inventory()?));
        let types: Vec<&str> = manifest["NSPrivacyCollectedDataTypes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|entry| entry["NSPrivacyCollectedDataType"].as_str())
            .collect();
        assert_eq!(
            types,
            [
                "NSPrivacyCollectedDataTypeUserID",
                "NSPrivacyCollectedDataTypeOtherUserContent"
            ]
        );
        assert_eq!(
            manifest["NSPrivacyAccessedAPITypes"][0]["NSPrivacyAccessedAPITypeReasons"][0],
            "CA92.1"
        );
        Ok(())
    }

    #[test]
    fn fraud_prevention_is_app_functionality_for_apple() -> anyhow::Result<()> {
        let manifest = privacy_manifest(Some(&inventory()?));
        assert_eq!(
            manifest["NSPrivacyCollectedDataTypes"][0]["NSPrivacyCollectedDataTypePurposes"],
            json!(["NSPrivacyCollectedDataTypePurposeAppFunctionality"])
        );
        Ok(())
    }

    #[test]
    fn without_an_inventory_nothing_is_collected() {
        let manifest = privacy_manifest(None);
        assert_eq!(manifest["NSPrivacyCollectedDataTypes"], json!([]));
        assert!(xcprivacy(None).contains("<key>NSPrivacyTracking</key>\n  <false/>"));
    }

    #[test]
    fn play_answers_mark_third_party_categories_as_shared() -> anyhow::Result<()> {
        let answers = play_data_safety(&inventory()?);
        assert!(answers.contains("| App activity: Other user-generated content | Yes | Yes | No | Yes | App functionality |"));
        assert!(answers.contains("| Personal info: User IDs | Yes | No | No | Yes | Fraud prevention, security, and compliance |"));
        assert!(answers.contains("request that their data is deleted? Yes"));
        Ok(())
    }

    const REPORTS: &str = r#"
[purposes.diagnostics]
description = "Find errors."
store = "diagnostics"

[reports.screen-errors]
purpose = "diagnostics"
description = "Error reports."
data = ["crash", "diagnostics"]
linked = false
optional = true
retention = "14 days"
legal_basis = "Art. 6(1)(f) GDPR"
"#;

    const SECOND_REPORT: &str = r#"
[reports.job-errors]
purpose = "service"
description = "Errors of background work."
data = ["diagnostics"]
linked = "undecided"
optional = false
retention = "14 days"
legal_basis = "Art. 6(1)(f) GDPR"
"#;

    fn with_reports(reports: &str) -> anyhow::Result<Inventory> {
        Ok(toml::from_str(&format!("{INVENTORY}{reports}"))?)
    }

    fn manifest_entry(inventory: &Inventory, name: &str) -> Vec<Value> {
        privacy_manifest(Some(inventory))["NSPrivacyCollectedDataTypes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|entry| entry["NSPrivacyCollectedDataType"] == name)
            .cloned()
            .collect()
    }

    #[test]
    fn a_report_adds_its_data_types_to_the_manifest() -> anyhow::Result<()> {
        let inventory = with_reports(REPORTS)?;
        for name in [
            "NSPrivacyCollectedDataTypeCrashData",
            "NSPrivacyCollectedDataTypeOtherDiagnosticData",
        ] {
            assert_eq!(
                manifest_entry(&inventory, name),
                [json!({
                    "NSPrivacyCollectedDataType": name,
                    "NSPrivacyCollectedDataTypeLinked": false,
                    "NSPrivacyCollectedDataTypeTracking": false,
                    "NSPrivacyCollectedDataTypePurposes": ["NSPrivacyCollectedDataTypePurposeAppFunctionality"],
                })]
            );
        }
        Ok(())
    }

    #[test]
    fn two_reports_with_the_same_data_give_one_answer_that_covers_both() -> anyhow::Result<()> {
        let inventory = with_reports(&format!("{REPORTS}{SECOND_REPORT}"))?;
        let diagnostics =
            manifest_entry(&inventory, "NSPrivacyCollectedDataTypeOtherDiagnosticData");
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0]["NSPrivacyCollectedDataTypeLinked"], true);
        let crash = manifest_entry(&inventory, "NSPrivacyCollectedDataTypeCrashData");
        assert_eq!(crash[0]["NSPrivacyCollectedDataTypeLinked"], false);
        let answers = play_data_safety(&inventory);
        assert!(answers.contains(
            "| App info and performance: Diagnostics | Yes | No | No | Yes | Analytics, App functionality |"
        ), "{answers}");
        assert!(
            answers.contains(
                "| App info and performance: Crash logs | Yes | No | No | No | Analytics |"
            ),
            "{answers}"
        );
        Ok(())
    }

    #[test]
    fn a_product_that_only_sends_reports_collects_data_for_play() -> anyhow::Result<()> {
        let processing = INVENTORY.split("[tables.items]").next().unwrap_or_default();
        let inventory = toml::from_str(&format!("{processing}{REPORTS}"))?;
        let answers = play_data_safety(&inventory);
        assert!(
            answers.contains("required user data types? Yes"),
            "{answers}"
        );
        Ok(())
    }
}
