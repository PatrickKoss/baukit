#![cfg(test)]
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    process::Command,
};

use baukit_cli::{
    AuthProvider, Component,
    compliance::{inventory, inventory::product::CRATE_DESTINATIONS, render},
    doctor, generate_new,
};
use regex::Regex;

use crate::snapshot_flavors;

use snapshot_flavors::snapshot_flavors;

fn messages(root: &Path) -> anyhow::Result<Vec<String>> {
    Ok(inventory::problems(root)?
        .into_iter()
        .map(|problem| format!("{}: {}", problem.path, problem.message))
        .collect())
}

#[test]
fn every_snapshot_flavor_ships_a_complete_inventory() -> anyhow::Result<()> {
    let mut failures = Vec::new();
    let flavors: Vec<_> = snapshot_flavors(Path::new("."))
        .map(|(flavor, _)| flavor)
        .collect();
    for flavor in flavors {
        let parent = tempfile::tempdir()?;
        let Some((_, mut options)) =
            snapshot_flavors(parent.path()).find(|(name, _)| *name == flavor)
        else {
            continue;
        };
        if flavor == "backend" {
            options.components.insert(Component::Worker);
            options.auth = Some(AuthProvider::Oidc);
            options.name = "backend-all".to_owned();
        }
        let root = generate_new(&options)?;
        for problem in messages(&root)? {
            failures.push(format!("{flavor}: {problem}"));
        }
        if flavor == "mobile-pwa" {
            options.auth = Some(AuthProvider::Oidc);
            options.name = "mobile-pwa-auth".to_owned();
            let root = generate_new(&options)?;
            for problem in messages(&root)? {
                failures.push(format!("mobile-pwa-auth: {problem}"));
            }
        }
    }
    assert_eq!(failures, Vec::<String>::new());
    Ok(())
}

const GLOBAL_KEY: &str = "backend/migrations/9001_global_key.sql";

fn check(root: &Path) -> anyhow::Result<(Option<i32>, String)> {
    let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(["check", "data-inventory", "--root"])
        .arg(root)
        .output()?;
    let mut text = String::from_utf8(output.stdout)?;
    text.push_str(&String::from_utf8(output.stderr)?);
    Ok((output.status.code(), text))
}

#[test]
fn a_synced_table_with_a_global_client_id_fails_until_a_reason_accepts_it() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let options = snapshot_flavors(parent.path())
        .find(|(flavor, _)| *flavor == "backend")
        .map(|(_, options)| options)
        .ok_or_else(|| anyhow::anyhow!("backend flavor"))?;
    let root = generate_new(&options)?;
    let (code, output) = check(&root)?;
    assert_eq!(code, Some(0), "{output}");

    let planted = root.join(GLOBAL_KEY);
    fs::write(
        &planted,
        "CREATE TABLE notes (id uuid PRIMARY KEY, owner_id uuid NOT NULL, revision bigint NOT NULL, deleted_at timestamptz);\n",
    )?;
    let (code, output) = check(&root)?;
    assert_eq!(code, Some(1), "{output}");
    let finding = "synced table `notes` has a unique key without `owner_id`: `notes_pkey` (id)";
    assert!(output.contains(finding), "{output}");

    fs::write(
        &planted,
        "ALTER TABLE items DROP CONSTRAINT items_pkey, ADD PRIMARY KEY (id);\n",
    )?;
    let config = root.join("baukit-check.toml");
    let original = fs::read_to_string(&config).unwrap_or_default();
    let accept = |reason: &str| {
        fs::write(
            &config,
            format!("{original}\n[data-inventory.global-keys]\nitems = \"{reason}\"\n"),
        )
    };
    let (code, output) = check(&root)?;
    assert_eq!(code, Some(1), "{output}");
    assert!(output.contains("`items_pkey` (id)"), "{output}");
    accept("The server creates every ID.")?;
    let (code, output) = check(&root)?;
    assert_eq!(code, Some(0), "{output}");
    accept(" ")?;
    let (code, output) = check(&root)?;
    assert_eq!(code, Some(1), "{output}");
    assert!(output.contains("`items` has no reason"), "{output}");

    accept("The server creates every ID.")?;
    fs::remove_file(planted)?;
    let (code, output) = check(&root)?;
    assert_eq!(code, Some(1), "{output}");
    assert!(output.contains("remove the entry"), "{output}");
    Ok(())
}

#[test]
fn a_unique_key_must_hold_the_column_that_names_the_owner() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let options = snapshot_flavors(parent.path())
        .find(|(flavor, _)| *flavor == "backend")
        .map(|(_, options)| options)
        .ok_or_else(|| anyhow::anyhow!("backend flavor"))?;
    let root = generate_new(&options)?;
    for (owners, key, missing) in [
        (&["user_id"][..], "id", Some("user_id")),
        (&["user_id"], "user_id, id", None),
        (&["owner_id", "user_id"], "user_id, id", Some("owner_id")),
        (&["owner_id", "user_id"], "owner_id, id", None),
    ] {
        let owners: String = owners
            .iter()
            .map(|owner| format!("{owner} uuid NOT NULL, "))
            .collect();
        fs::write(
            root.join(GLOBAL_KEY),
            format!(
                "CREATE TABLE notes (id uuid, {owners}revision bigint NOT NULL, deleted_at timestamptz, PRIMARY KEY ({key}));\n"
            ),
        )?;
        let (_, output) = check(&root)?;
        let Some(owner) = missing else {
            assert!(!output.contains("unique key"), "{owners}{key}: {output}");
            continue;
        };
        for part in [
            format!("synced table `notes` has a unique key without `{owner}`: `notes_pkey` ("),
            format!("Key the table by `PRIMARY KEY ({owner}, id)`"),
        ] {
            assert!(output.contains(&part), "{owners}{key}: {output}");
        }
    }
    Ok(())
}

fn platform_product(parent: &Path) -> anyhow::Result<std::path::PathBuf> {
    let options = snapshot_flavors(parent)
        .find(|(flavor, _)| *flavor == "platform")
        .map(|(_, options)| options)
        .ok_or_else(|| anyhow::anyhow!("platform flavor"))?;
    generate_new(&options)
}

#[test]
fn doctor_names_a_platform_product_that_keeps_its_receipts_forever() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = platform_product(parent.path())?;
    let maintenance = root.join("backend/crates/snapshot-app-bin/src/maintenance.rs");
    let source = fs::read_to_string(&maintenance)?;
    let purge = ".with_all(baukit_suite::platform::purges(pool))";
    assert!(source.contains(purge), "{source}");
    fs::write(&maintenance, source.replace(purge, ""))?;
    let error = doctor(&root).expect_err("no receipt purge").to_string();
    assert!(
        error.contains("missing the purge of platform receipts in declared backend crates"),
        "{error}"
    );
    Ok(())
}

#[test]
fn a_new_column_fails_until_it_is_classified() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = platform_product(parent.path())?;
    fs::write(
        root.join("backend/migrations/9001_items_email.sql"),
        "ALTER TABLE items ADD COLUMN email TEXT;\n",
    )?;
    assert_eq!(
        messages(&root)?,
        vec![
            "data-inventory.toml: items.email from backend/migrations is not classified".to_owned()
        ]
    );
    let inventory = fs::read_to_string(root.join("data-inventory.toml"))?.replacen(
        "name = { category = \"user-content\", personal = true }\n",
        "name = { category = \"user-content\", personal = true }\nemail = { category = \"email\", personal = true }\n",
        1,
    );
    fs::write(root.join("data-inventory.toml"), inventory)?;
    assert_eq!(messages(&root)?, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_confidential_prototype_column_needs_a_read_audit_in_the_backend() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = platform_product(parent.path())?;
    fs::write(
        root.join("backend/migrations/9001_items_drawing.sql"),
        "ALTER TABLE items ADD COLUMN drawing TEXT;\n",
    )?;
    let classified = fs::read_to_string(root.join("data-inventory.toml"))?.replacen(
        "name = { category = \"user-content\", personal = true }\n",
        "name = { category = \"user-content\", personal = true }\ndrawing = { category = \"user-content\", personal = true, class = \"confidential-prototype\" }\n",
        1,
    );
    fs::write(root.join("data-inventory.toml"), &classified)?;
    assert_eq!(
        messages(&root)?,
        vec!["data-inventory.toml: table items has a confidential-prototype column and needs `read_audit = \"...\"` naming the code that loads it as Confidential<...>".to_owned()]
    );

    let audited = classified.replace(
        "[tables.items.columns]",
        "read_audit = \"drawing: Confidential<String>\"\n\n[tables.items.columns]",
    );
    fs::write(root.join("data-inventory.toml"), audited)?;
    assert_eq!(
        messages(&root)?,
        vec!["data-inventory.toml: items: read_audit text `drawing: Confidential<String>` does not appear in the backend source".to_owned()]
    );

    let source = root.join("backend/crates/prototypes/src");
    fs::create_dir_all(&source)?;
    fs::write(source.join("lib.rs"), "// drawing: Confidential<String>\n")?;
    assert_eq!(messages(&root)?.len(), 1, "a comment is not a read");

    fs::write(
        source.join("lib.rs"),
        "struct Row {\n    drawing: Confidential<String>,\n}\n",
    )?;
    assert_eq!(messages(&root)?, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_dropped_column_left_in_the_inventory_is_stale() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = platform_product(parent.path())?;
    fs::write(
        root.join("backend/migrations/9001_items_drop_name.sql"),
        "ALTER TABLE items DROP COLUMN name;\n",
    )?;
    assert_eq!(
        messages(&root)?,
        vec!["data-inventory.toml: items.name is stale: no migration in backend/migrations creates it".to_owned()]
    );
    Ok(())
}

#[test]
fn an_unsupported_statement_names_the_file_and_statement() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = platform_product(parent.path())?;
    fs::write(
        root.join("backend/migrations/9001_foreign.sql"),
        "CREATE FOREIGN TABLE remote_items (id UUID) SERVER archive;\n",
    )?;
    let problems = messages(&root)?;
    assert_eq!(problems.len(), 1);
    assert!(
        problems.iter().all(
            |problem| problem.starts_with("backend/migrations/9001_foreign.sql")
                && problem.contains("unsupported statement `CREATE FOREIGN TABLE")
        ),
        "{problems:?}"
    );
    Ok(())
}

#[test]
fn erasure_and_export_coverage_must_exist_in_the_product() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = platform_product(parent.path())?;
    let inventory = fs::read_to_string(root.join("data-inventory.toml"))?
        .replace(
            "delete = \"DELETE FROM user_identities WHERE subject = $1\" }\nexport = { route = \"GET /me/export\" }",
            "delete = \"DELETE FROM user_identities WHERE user_id = $1\" }\nexport = { route = \"GET /me/profile\" }",
        );
    fs::write(root.join("data-inventory.toml"), inventory)?;
    assert_eq!(
        messages(&root)?,
        vec![
            "data-inventory.toml: user_identities: erasure text `DELETE FROM user_identities WHERE user_id = $1` does not appear in the backend source".to_owned(),
            "data-inventory.toml: user_identities: export route `GET /me/profile` is not in the OpenAPI schema".to_owned(),
        ]
    );
    Ok(())
}

#[test]
fn an_unlisted_egress_destination_fails() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = platform_product(parent.path())?;
    let text = fs::read_to_string(root.join("data-inventory.toml"))?;
    let without_hub = text.replace("[egress.hub]", "[egress.retired-hub]");
    fs::write(root.join("data-inventory.toml"), without_hub)?;
    let problems = messages(&root)?;
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("egress destination `hub`"))
    );
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("[egress.retired-hub] is stale"))
    );
    Ok(())
}

fn backend_product(parent: &Path) -> anyhow::Result<std::path::PathBuf> {
    let options = snapshot_flavors(parent)
        .find(|(flavor, _)| *flavor == "backend")
        .map(|(_, options)| options)
        .ok_or_else(|| anyhow::anyhow!("backend flavor"))?;
    generate_new(&options)
}

fn product_crate(root: &Path) -> anyhow::Result<std::path::PathBuf> {
    fs::read_dir(root.join("backend/crates"))?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .find(|path| path.to_string_lossy().ends_with("-bin"))
        .ok_or_else(|| anyhow::anyhow!("bin crate"))
}

#[test]
fn a_client_named_through_a_helper_is_a_finding_with_file_and_line() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = backend_product(parent.path())?;
    let (code, output) = check(&root)?;
    assert_eq!(code, Some(0), "{output}");

    let source = product_crate(&root)?.join("src/extra.rs");
    fs::write(
        &source,
        "use baukit_egress::{EgressOptions, GuardedClient};

fn named(name: &'static str) -> GuardedClient {
    GuardedClient::new(name, EgressOptions::default()).expect(\"client\")
}

pub fn extra() -> GuardedClient {
    named(\"extra\")
}
",
    )?;
    let (code, output) = check(&root)?;
    assert_eq!(code, Some(1), "{output}");
    assert!(
        output.contains(
            "src/extra.rs:4: the destination name of `GuardedClient::new` is not a string literal"
        ),
        "{output}"
    );

    fs::write(
        &source,
        "use baukit_egress::{EgressOptions, GuardedClient};

pub fn extra() -> GuardedClient {
    GuardedClient::new(\"extra\", EgressOptions::default()).expect(\"client\")
}
",
    )?;
    let (code, output) = check(&root)?;
    assert_eq!(code, Some(1), "{output}");
    assert!(output.contains("egress destination `extra`"), "{output}");
    assert!(!output.contains("is not a string literal"), "{output}");
    Ok(())
}

#[test]
fn a_stale_mobile_privacy_manifest_fails() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let options = snapshot_flavors(parent.path())
        .find(|(flavor, _)| *flavor == "combined")
        .map(|(_, options)| options)
        .ok_or_else(|| anyhow::anyhow!("combined flavor"))?;
    let root = generate_new(&options)?;
    fs::write(root.join(inventory::MOBILE_PRIVACY_MANIFEST), "{}\n")?;
    assert_eq!(
        messages(&root)?,
        vec![
            "mobile/privacy-manifest.json: missing or stale; run `baukit compliance render`"
                .to_owned()
        ]
    );
    render(&root, None)?;
    assert_eq!(messages(&root)?, Vec::<String>::new());
    Ok(())
}

fn auth_product(parent: &Path) -> anyhow::Result<std::path::PathBuf> {
    let options = snapshot_flavors(parent)
        .find(|(flavor, _)| *flavor == "auth")
        .map(|(_, options)| options)
        .ok_or_else(|| anyhow::anyhow!("auth flavor"))?;
    generate_new(&options)
}

#[test]
fn an_app_config_without_the_privacy_manifest_fails() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = auth_product(parent.path())?;
    let config_path = root.join(inventory::MOBILE_APP_CONFIG);
    let config = fs::read_to_string(&config_path)?;
    assert!(messages(&root)?.is_empty());
    fs::write(
        &config_path,
        config.replace("    privacyManifests: privacyManifest,\n", ""),
    )?;
    assert_eq!(
        messages(&root)?,
        vec![
            "mobile/app.config.ts: lacks `privacyManifests:`; import ./privacy-manifest.json and pass it as ios.privacyManifests"
                .to_owned()
        ]
    );
    Ok(())
}

#[test]
fn the_deletion_link_of_the_template_fails_once_the_product_is_live() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = auth_product(parent.path())?;
    assert!(messages(&root)?.is_empty());
    let notes = inventory::notes(&root)?;
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert!(
        notes
            .iter()
            .all(|note| note.message.contains("account_deletion_url"))
    );

    let manifest = root.join("baukit.toml");
    let text = fs::read_to_string(&manifest)?;
    fs::write(&manifest, format!("{text}\n[release]\nlive = true\n"))?;
    let problems = messages(&root)?;
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert!(
        problems[0].contains("account_deletion_url.testing names `testing.example.com`")
            && problems[1].contains("account_deletion_url.production names `example.com`"),
        "{problems:?}"
    );
    assert!(inventory::notes(&root)?.is_empty());
    Ok(())
}

#[test]
fn a_mobile_account_product_without_a_deletion_link_fails() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = auth_product(parent.path())?;
    let path = root.join("data-inventory.toml");
    let text = fs::read_to_string(&path)?;
    let pattern = Regex::new(r#"(?m)^account_deletion_url = .*$"#)?;
    assert!(
        pattern.is_match(&text),
        "the auth inventory has a deletion link"
    );
    fs::write(
        &path,
        pattern.replace(&text, "account_deletion_url = {}").as_ref(),
    )?;
    let problems = messages(&root)?;
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].starts_with(
        "data-inventory.toml: [store] account_deletion_url.production must be an https:// page"
    ));
    Ok(())
}

fn rust_files(directory: &Path) -> anyhow::Result<Vec<std::path::PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if path.is_dir() {
            files.extend(rust_files(&path)?);
        } else {
            files.push(path);
        }
    }
    Ok(files)
}

#[test]
fn crate_destinations_match_the_guarded_clients_in_baukit_crates() -> anyhow::Result<()> {
    let pattern = Regex::new(
        r#"(?:Guarded(?:Client|Connector|GrpcChannel)|UnguardedCalls)::(?:new|with_resolver)\(\s*(?:"([^"]+)"|([A-Z_]+))"#,
    )?;
    let constant = Regex::new(r#"const ([A-Z_]+): &str = "([^"]+)";"#)?;
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("../rust/crates");
    let mut found = BTreeSet::new();
    for path in rust_files(&crates)? {
        let path = path.as_path();
        let in_src = path.components().any(|part| part.as_os_str() == "src");
        let is_test = path.components().any(|part| part.as_os_str() == "tests")
            || path.file_name().is_some_and(|name| name == "tests.rs");
        if !in_src || is_test || path.extension().is_none_or(|ext| ext != "rs") {
            continue;
        }
        let source = fs::read_to_string(path)?;
        let production: String = source
            .split("#[cfg(test)]\nmod tests")
            .next()
            .unwrap_or_default()
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        let constants: BTreeMap<&str, &str> = constant
            .captures_iter(&production)
            .map(|captures| captures.extract())
            .map(|(_, [name, value])| (name, value))
            .collect();
        for captures in pattern.captures_iter(&production) {
            let (_, [name]) = captures.extract();
            found.insert((*constants.get(name).unwrap_or(&name)).to_owned());
        }
    }
    let listed: BTreeSet<String> = CRATE_DESTINATIONS
        .iter()
        .map(|(_, _, name)| (*name).to_owned())
        .collect();
    assert_eq!(found, listed);
    Ok(())
}

use crate::snapshot_compliance;

use snapshot_compliance::{COMPLIANCE_FLAVORS, compliance_snapshot_dir, render_compliance};

#[test]
fn compliance_render_matches_the_golden_documents() -> anyhow::Result<()> {
    for flavor in COMPLIANCE_FLAVORS {
        let parent = tempfile::tempdir()?;
        let options = snapshot_flavors(parent.path())
            .find(|(name, _)| *name == flavor)
            .map(|(_, options)| options)
            .ok_or_else(|| anyhow::anyhow!("{flavor} flavor"))?;
        let root = generate_new(&options)?;
        let out = parent.path().join("rendered");
        render_compliance(&root, &out)?;
        assert_eq!(
            read_flat(&out)?,
            read_flat(&compliance_snapshot_dir(flavor))?,
            "run `cargo run --example bless_snapshots` and review the diff"
        );
    }
    Ok(())
}

#[test]
fn c5_architecture_criteria_render_only_with_an_architecture_description() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = platform_product(parent.path())?;
    let with = parent.path().join("with");
    render(&root, Some(&with))?;
    let criteria = fs::read_to_string(with.join("c5-architecture.md"))?;
    for criterion in ["COS-03", "COS-04", "COS-06", "OIS-03"] {
        assert!(
            criteria.contains(&format!("| {criterion} |")),
            "{criterion}"
        );
    }
    fs::remove_file(root.join("docs/architecture.md"))?;
    let without = parent.path().join("without");
    render(&root, Some(&without))?;
    assert!(!without.join("c5-architecture.md").exists());
    Ok(())
}

#[test]
fn a_product_control_with_a_baukit_id_is_rejected() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = platform_product(parent.path())?;
    fs::create_dir_all(root.join("compliance"))?;
    fs::write(
        root.join("compliance/controls.toml"),
        snapshot_compliance::PRODUCT_CONTROLS.replace("APP-01", "BK-99"),
    )?;
    let error = render(&root, None).err().map(|error| format!("{error:#}"));
    assert!(
        error
            .as_deref()
            .is_some_and(|text| text.contains("BK-99 uses the baukit prefix")),
        "{error:?}"
    );
    Ok(())
}

#[test]
fn a_product_mapping_to_an_unknown_clause_is_rejected() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = platform_product(parent.path())?;
    fs::create_dir_all(root.join("compliance"))?;
    fs::write(
        root.join("compliance/controls.toml"),
        snapshot_compliance::PRODUCT_CONTROLS.replace("\"8.13\"", "\"A.12.3\""),
    )?;
    let error = render(&root, None).err().map(|error| format!("{error:#}"));
    assert!(
        error
            .as_deref()
            .is_some_and(|text| text.contains("APP-01 maps to iso27001 `A.12.3`")),
        "{error:?}"
    );
    Ok(())
}

/// Every file of a directory, by name.
fn read_flat(directory: &Path) -> anyhow::Result<Vec<(String, String)>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| anyhow::anyhow!("file name"))?
            .to_owned();
        files.push((name, fs::read_to_string(&path)?));
    }
    files.sort();
    Ok(files)
}

#[test]
fn inventory_init_lists_every_column_unclassified_and_never_overwrites() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let root = platform_product(parent.path())?;
    assert!(inventory::init(&root).is_err());
    fs::remove_file(root.join("data-inventory.toml"))?;
    inventory::init(&root)?;
    let written = fs::read_to_string(root.join("data-inventory.toml"))?;
    assert!(written.contains(
        "# [tables.items.columns]\n# created_at = { category = \"\", personal = true }\n# deleted_at = { category = \"\", personal = true }\n# id ="
    ));
    let problems = messages(&root)?;
    assert!(problems.contains(
        &"data-inventory.toml: items.owner_id from backend/migrations is not classified".to_owned()
    ));
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("platform_entitlement_cache.subject"))
    );
    assert!(inventory::init(&root).is_err());
    assert_eq!(
        fs::read_to_string(root.join("data-inventory.toml"))?,
        written
    );
    Ok(())
}
