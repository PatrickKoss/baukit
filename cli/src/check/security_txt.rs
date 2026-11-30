use std::{fs, io, path::Path};

use anyhow::{Context, Result};

use super::{CheckContext, Finding, Rule, relative, walk};
use crate::security_txt::{
    CivilDate, FILE_NAME, api_canonicals, missing_canonicals, problems, refresh,
};

const NAME: &str = "security-txt";
const MANIFEST: &str = "baukit.toml";
const PUBLIC_CAPABILITIES: [&str; 3] = ["backend", "web", "pwa"];
const DEFAULT_DOMAIN: &str = crate::manifest::DEFAULT_GITOPS_DOMAIN;
const API_FILE_PREFIX: &str = "backend/crates/";
const API_FILE_SUFFIX: &str = "-bin/src/security.txt";

/// RFC 9116 `security.txt` files carry a `Contact` and an `Expires` between 30 days and a year
/// ahead, and a product that serves a public origin has at least one.
pub struct SecurityTxt;

impl Rule for SecurityTxt {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let today = CivilDate::today()?;
        let files = walk::files(context.root, |path| walk::file_name(path) == FILE_NAME)?;
        let product = Product::read(context.root)?;
        let mut findings = Vec::new();
        if files.is_empty() && product.as_ref().is_some_and(Product::serves_public_origin) {
            findings.push(Finding::error(
                NAME,
                MANIFEST,
                "the product serves a public origin but has no security.txt; `baukit new` writes one per origin",
            ));
        }
        for path in files {
            let shown = relative(context.root, &path);
            let text = fs::read_to_string(&path)
                .with_context(|| format!("failed to read {}", path.display()))?;
            if context.options.update {
                fs::write(&path, refresh(&text, today))
                    .with_context(|| format!("failed to write {}", path.display()))?;
                findings.push(Finding::note(NAME, shown, "renewed `Expires`"));
                continue;
            }
            findings.extend(
                problems(&text, today)
                    .into_iter()
                    .map(|problem| Finding::error(NAME, shown.as_str(), problem)),
            );
            if let Some(expected) = product
                .as_ref()
                .and_then(|product| product.api_canonicals(&shown))
            {
                findings.extend(missing_canonicals(&text, &expected).into_iter().map(|uri| {
                    Finding::error(
                        NAME,
                        shown.as_str(),
                        format!("the API serves this file at {uri}; add `Canonical: {uri}`"),
                    )
                }));
            }
        }
        Ok(findings)
    }
}

struct Product {
    manifest: toml::Table,
}

impl Product {
    fn read(root: &Path) -> Result<Option<Self>> {
        let path = root.join(MANIFEST);
        let source = match fs::read_to_string(&path) {
            Ok(source) => source,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| format!("failed to read {}", path.display()));
            }
        };
        let manifest =
            toml::from_str(&source).with_context(|| format!("invalid {}", path.display()))?;
        Ok(Some(Self { manifest }))
    }

    fn value(&self, table: &str, key: &str) -> Option<&toml::Value> {
        self.manifest.get(table)?.as_table()?.get(key)
    }

    fn capability(&self, name: &str) -> bool {
        self.value("capabilities", name)
            .and_then(toml::Value::as_bool)
            .unwrap_or(false)
    }

    fn serves_public_origin(&self) -> bool {
        PUBLIC_CAPABILITIES.iter().any(|name| self.capability(name))
    }

    /// The URIs the API serves `shown` from, when `shown` is the file the API binary embeds.
    fn api_canonicals(&self, shown: &str) -> Option<Vec<String>> {
        let crate_name = shown
            .strip_prefix(API_FILE_PREFIX)?
            .strip_suffix(API_FILE_SUFFIX)?;
        let app = self.value("app", "name").and_then(toml::Value::as_str)?;
        if crate_name != app || !self.capability("backend") {
            return None;
        }
        let domain = self
            .value("gitops", "domain")
            .and_then(toml::Value::as_str)
            .unwrap_or(DEFAULT_DOMAIN);
        Some(api_canonicals(app, domain))
    }
}
