#![cfg(test)]
use std::{fs, path::Path};

use baukit_cli::{
    AuthProvider,
    compliance::{inventory, render},
    generate_new,
};

use crate::snapshot_flavors::snapshot_flavors;

const INVENTORY: &str = "data-inventory.toml";

/// The combined product with web, mobile and backend, signed in through `auth`.
fn product(parent: &Path, auth: AuthProvider) -> anyhow::Result<std::path::PathBuf> {
    let mut options = snapshot_flavors(parent)
        .find(|(name, _)| *name == "combined")
        .map(|(_, options)| options)
        .ok_or_else(|| anyhow::anyhow!("no combined flavor"))?;
    options.auth = Some(auth);
    generate_new(&options)
}

fn problems(root: &Path) -> anyhow::Result<Vec<String>> {
    Ok(inventory::problems(root)?
        .into_iter()
        .map(|problem| format!("{}: {}", problem.path, problem.message))
        .collect())
}

fn append(root: &Path, text: &str) -> anyhow::Result<()> {
    let path = root.join(INVENTORY);
    fs::write(&path, format!("{}{text}", fs::read_to_string(&path)?))?;
    Ok(())
}

fn edit(path: &Path, from: &str, to: &str) -> anyhow::Result<()> {
    let text = fs::read_to_string(path)?;
    assert!(text.contains(from), "{} lacks {from}", path.display());
    fs::write(path, text.replacen(from, to, 1))?;
    Ok(())
}

fn drop_egress(root: &Path, name: &str) -> anyhow::Result<()> {
    let path = root.join(INVENTORY);
    let mut inventory: toml::Table = toml::from_str(&fs::read_to_string(&path)?)?;
    let removed = inventory
        .get_mut("egress")
        .and_then(toml::Value::as_table_mut)
        .and_then(|egress| egress.remove(name));
    assert!(removed.is_some(), "no [egress.{name}]");
    fs::write(&path, toml::to_string(&inventory)?)?;
    Ok(())
}

fn assert_only(found: &[String], expected: &[&str]) {
    assert_eq!(found.len(), expected.len(), "{found:#?}");
    for text in expected {
        assert!(
            found.iter().any(|problem| problem.contains(text)),
            "no problem says {text}: {found:#?}"
        );
    }
}

#[test]
fn every_sign_in_vendor_ships_a_complete_inventory() -> anyhow::Result<()> {
    for auth in [
        AuthProvider::Oidc,
        AuthProvider::Clerk,
        AuthProvider::Workos,
    ] {
        let parent = tempfile::tempdir()?;
        let root = product(parent.path(), auth)?;
        assert_eq!(problems(&root)?, Vec::<String>::new(), "{auth:?}");
    }
    Ok(())
}

#[test]
fn a_vendor_sdk_without_an_entry_fails() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = product(parent.path(), AuthProvider::Oidc)?;
    drop_egress(&root, "purchases")?;
    let missing = "mobile/package.json depends on `react-native-purchases`, which sends data from the app to RevenueCat";
    assert_only(&problems(&root)?, &[missing]);

    append(
        &root,
        "\n[egress.oidc-store]\nrecipient = \"RevenueCat\"\nrecipient_id = \"revenuecat\"\nrole = \"subprocessor\"\npurpose = \"x\"\nlocation = \"US\"\n",
    )?;
    assert_only(
        &problems(&root)?,
        &[missing, "[egress.oidc-store] is stale"],
    );
    Ok(())
}

#[test]
fn an_allowed_origin_without_an_entry_fails() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = product(parent.path(), AuthProvider::Oidc)?;
    edit(
        &root.join("web/csp/origins.ts"),
        "    suiteHub:",
        "    vendorConnect: ['https://cdn.fonts.example', policySlot('SOCKET_URL')],\n    vendorImages: ['https://img.clerk.com', `https://${REGION}.fonts.example`],\n    suiteHub:",
    )?;
    let computed =
        "web/csp/origins.ts: the host `${REGION}.fonts.example` is put together at run time";
    assert_only(
        &problems(&root)?,
        &[
            "allows `cdn.fonts.example`; declare who answers there in an [egress.<name>] entry with `side = \"client\"` and `hosts = [\"cdn.fonts.example\"]`",
            "allows `img.clerk.com`; declare who answers there in an [egress.<name>] entry with `side = \"client\"` and `recipient_id = \"clerk\"`",
            "allows the origin in `SOCKET_URL`",
            computed,
        ],
    );

    append(
        &root,
        r#"
[egress.fonts]
recipient = "Example Fonts"
role = "third-party"
purpose = "load the fonts"
location = "EU"
side = "client"
hosts = ["*.fonts.example"]

[egress.avatars]
recipient = "Clerk"
recipient_id = "clerk"
role = "subprocessor"
purpose = "show avatars"
location = "US"
side = "client"

[egress.live-updates]
recipient = "Socket server"
role = "own-infrastructure"
purpose = "push changes to open pages"
location = "EU"
side = "client"
config = "SOCKET_URL"
"#,
    )?;
    assert_only(&problems(&root)?, &[computed]);
    Ok(())
}

#[test]
fn a_client_entry_does_not_cover_a_backend_destination() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = product(parent.path(), AuthProvider::Oidc)?;
    edit(
        &root.join(INVENTORY),
        "callers = [\"api\"]\nconfig = \"flags.ofrep_url\"",
        "side = \"client\"",
    )?;
    assert_only(
        &problems(&root)?,
        &["egress destination `flagd` from crate baukit-flags is not listed"],
    );
    Ok(())
}

#[test]
fn malformed_party_fields_fail() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = product(parent.path(), AuthProvider::Oidc)?;
    append(
        &root,
        r#"
[egress.partner]
recipient = "Partner"
recipient_id = "partner"
role = "third-party"
purpose = "x"
location = "EU"
side = "client"
callers = ["api"]
config = "partner url"
apps = ["Second App"]
hosts = ["https://partner.example/api"]
"#,
    )?;
    assert_only(
        &problems(&root)?,
        &[
            "[egress.partner] has recipient_id `partner`, which the catalog does not know",
            "[egress.partner] has `side = \"client\"`, so the app opens the connection",
            "[egress.partner] has a `config` that is not the name of a config key",
            "its role must be `own-infrastructure`",
            "[egress.partner] lists the app `Second App`",
            "[egress.partner] lists the host `https://partner.example/api`",
        ],
    );
    Ok(())
}

#[test]
fn a_webhook_needs_an_entry_and_a_route_the_product_serves() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = product(parent.path(), AuthProvider::Oidc)?;
    edit(
        &root.join("backend/openapi.json"),
        "\"paths\": {",
        "\"paths\": {\n    \"/billing/webhooks/revenuecat\": { \"post\": {} },",
    )?;
    assert_only(
        &problems(&root)?,
        &[
            "`POST /billing/webhooks/revenuecat` takes calls from RevenueCat; declare it in an [ingress.<name>] entry with `recipient_id = \"revenuecat\"`",
        ],
    );

    append(
        &root,
        r#"
[ingress.revenuecat]
sender = "RevenueCat"
recipient_id = "revenuecat"
route = "POST /billing/webhooks/revenuecat"
purpose = "learn about renewals"
location = "US"
data = ["purchase"]
"#,
    )?;
    assert_eq!(problems(&root)?, Vec::<String>::new());
    render(&root, None)?;
    let record = fs::read_to_string(root.join("compliance/generated/record-of-processing.md"))?;
    assert!(record.contains(
        "| RevenueCat | `POST /billing/webhooks/revenuecat` | learn about renewals | US | purchase history |"
    ));

    edit(
        &root.join(INVENTORY),
        "route = \"POST /billing",
        "route = \"POST /moved/billing",
    )?;
    assert_only(
        &problems(&root)?,
        &[
            "`POST /billing/webhooks/revenuecat` takes calls from RevenueCat",
            "[ingress.revenuecat] names the route `POST /moved/billing/webhooks/revenuecat`",
        ],
    );
    Ok(())
}
