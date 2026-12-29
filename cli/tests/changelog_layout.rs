use std::fs;

use anyhow::Result;
use baukit_cli::{AuthProvider, Component, NewOptions, generate_new};

use crate::snapshot_flavors::snapshot_flavors;

/// The clients whose files `baukit-format` checks in a generated product.
const FORMATTED_CLIENTS: [&str; 2] = ["mobile", "web"];

fn layout_faults(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    lines
        .windows(2)
        .enumerate()
        .filter_map(|(index, pair)| {
            let heading = pair.iter().any(|line| line.starts_with('#'));
            let blank = pair.iter().filter(|line| line.is_empty()).count();
            let fault = blank == 2 || (heading && blank == 0);
            fault.then(|| format!("line {}: {pair:?}", index + 1))
        })
        .collect()
}

fn with_web_build(auth: AuthProvider, options: &mut NewOptions) {
    options.components.insert(Component::Mobile);
    options.components.insert(Component::Pwa);
    options.auth = Some(auth);
}

#[test]
fn every_client_changelog_has_one_blank_line_around_headings() -> Result<()> {
    let parent = tempfile::tempdir()?;
    let mut products: Vec<(String, NewOptions)> = snapshot_flavors(parent.path())
        .map(|(name, options)| (name.to_owned(), options))
        .collect();
    for auth in [
        AuthProvider::Oidc,
        AuthProvider::Clerk,
        AuthProvider::Workos,
    ] {
        let (_, mut options) = snapshot_flavors(parent.path())
            .next()
            .ok_or_else(|| anyhow::anyhow!("no flavor"))?;
        with_web_build(auth, &mut options);
        products.push((format!("mobile-pwa-{auth:?}"), options));
    }
    let mut faults = Vec::new();
    let mut checked = 0;
    for (name, mut options) in products {
        options.directory = parent.path().join(&name);
        fs::create_dir_all(&options.directory)?;
        let product = generate_new(&options)?;
        for client in FORMATTED_CLIENTS {
            let changelog = product.join(client).join("CHANGELOG.md");
            if !changelog.exists() {
                continue;
            }
            checked += 1;
            faults.extend(
                layout_faults(&fs::read_to_string(changelog)?)
                    .into_iter()
                    .map(|fault| format!("{name}: {client}/CHANGELOG.md {fault}")),
            );
        }
    }
    assert!(checked > 0, "no flavor has a client changelog");
    assert!(faults.is_empty(), "{}", faults.join("\n"));
    Ok(())
}

#[test]
fn the_layout_check_finds_a_doubled_and_a_missing_blank_line() {
    assert_eq!(layout_faults("## 2\n\n- text\n\n## 1\n").len(), 0);
    assert_eq!(layout_faults("## 2\n\n\n## 1\n").len(), 1);
    assert_eq!(layout_faults("- text\n## 1\n").len(), 1);
}
