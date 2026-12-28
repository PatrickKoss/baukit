use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
    sync::LazyLock,
};

use anyhow::{Context, Result};
use globset::Glob;
use regex::Regex;
use serde_json::Value;

use super::{CONFIG_FILE, CheckContext, Finding, Rule, relative, walk};

const NAME: &str = "localization";
const DEFAULT_REFERENCE: &str = "en";
const LOCALE_TOKEN: &str = "{locale}";

static PLACEHOLDER_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\{\{[^{}]+\}\}|\{[^{}]+\}").ok());

/// Validates translation catalog parity, non-empty values, interpolation placeholders, and
/// untranslated multi-word strings when `[localization]` is configured in `baukit-check.toml`.
pub struct Localization;

impl Rule for Localization {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let cfg = &context.config.localization;
        if cfg.catalogs.is_empty() && cfg.locales.is_empty() {
            return Ok(Vec::new());
        }
        let reference = cfg.reference.as_deref().unwrap_or(DEFAULT_REFERENCE);
        let targets: Vec<&str> = cfg
            .locales
            .iter()
            .map(String::as_str)
            .filter(|locale| *locale != reference)
            .collect();
        let allowed: BTreeSet<&str> = cfg.allowed_identical.iter().map(String::as_str).collect();
        let mut findings = Vec::new();
        for pattern in &cfg.catalogs {
            check_catalog_pattern(
                context.root,
                pattern,
                reference,
                &targets,
                &allowed,
                &mut findings,
            )?;
        }
        Ok(findings)
    }
}

fn check_catalog_pattern(
    root: &Path,
    pattern: &str,
    reference: &str,
    targets: &[&str],
    allowed: &BTreeSet<&str>,
    findings: &mut Vec<Finding>,
) -> Result<()> {
    if !pattern.contains(LOCALE_TOKEN) {
        findings.push(Finding::error(
            NAME,
            CONFIG_FILE,
            format!("localization catalog pattern `{pattern}` must contain `{LOCALE_TOKEN}`"),
        ));
        return Ok(());
    }
    let ref_pattern = pattern.replace(LOCALE_TOKEN, reference);
    let matcher = Glob::new(&ref_pattern)
        .with_context(|| format!("invalid localization catalog glob `{ref_pattern}`"))?
        .compile_matcher();
    let ref_files = walk::files(root, |path| matcher.is_match(relative(root, path)))?;
    if ref_files.is_empty() {
        findings.push(Finding::error(
            NAME,
            CONFIG_FILE,
            format!("no localization catalog files matched `{ref_pattern}`"),
        ));
        return Ok(());
    }
    for ref_path in ref_files {
        let ref_rel = relative(root, &ref_path);
        let Some(ref_entries) = load_catalog(&ref_path, &ref_rel, findings)? else {
            continue;
        };
        for target_locale in targets {
            let Some(target_rel) =
                target_path_for_locale(pattern, &ref_rel, reference, target_locale)
            else {
                findings.push(Finding::error(
                    NAME,
                    &ref_rel,
                    format!(
                        "could not derive `{target_locale}` catalog path from pattern `{pattern}`"
                    ),
                ));
                continue;
            };
            let target_path = root.join(&target_rel);
            let Some(target_entries) = load_catalog(&target_path, &target_rel, findings)? else {
                continue;
            };
            compare_catalogs(
                &target_rel,
                reference,
                &ref_entries,
                &target_entries,
                allowed,
                findings,
            );
        }
    }
    Ok(())
}

fn target_path_for_locale(
    pattern: &str,
    ref_rel: &str,
    reference: &str,
    locale: &str,
) -> Option<String> {
    let (prefix, _suffix) = pattern.split_once(LOCALE_TOKEN)?;
    let after_prefix = ref_rel.strip_prefix(prefix)?;
    let rest = after_prefix.strip_prefix(reference)?;
    Some(format!("{prefix}{locale}{rest}"))
}

fn load_catalog(
    path: &Path,
    shown: &str,
    findings: &mut Vec<Finding>,
) -> Result<Option<BTreeMap<String, String>>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            findings.push(Finding::error(
                NAME,
                shown,
                "missing localization catalog file",
            ));
            return Ok(None);
        }
        Err(error) => {
            return Err(error).with_context(|| format!("failed to read {}", path.display()));
        }
    };
    let parsed: Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(error) => {
            findings.push(Finding::error(
                NAME,
                shown,
                format!("invalid JSON in localization catalog: {error}"),
            ));
            return Ok(None);
        }
    };
    let mut entries = BTreeMap::new();
    flatten_json("", &parsed, shown, &mut entries, findings);
    Ok(Some(entries))
}

fn flatten_json(
    prefix: &str,
    value: &Value,
    shown: &str,
    entries: &mut BTreeMap<String, String>,
    findings: &mut Vec<Finding>,
) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                let next = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                flatten_json(&next, child, shown, entries, findings);
            }
        }
        Value::String(text) => {
            if text.trim().is_empty() {
                findings.push(Finding::error(
                    NAME,
                    shown,
                    format!("empty translation value for key `{prefix}`"),
                ));
            }
            entries.insert(prefix.to_owned(), text.clone());
        }
        _ => {
            findings.push(Finding::error(
                NAME,
                shown,
                format!("non-string translation value for key `{prefix}`"),
            ));
        }
    }
}

fn compare_catalogs(
    target_rel: &str,
    reference: &str,
    ref_entries: &BTreeMap<String, String>,
    target_entries: &BTreeMap<String, String>,
    allowed: &BTreeSet<&str>,
    findings: &mut Vec<Finding>,
) {
    for (key, ref_val) in ref_entries {
        let Some(target_val) = target_entries.get(key) else {
            findings.push(Finding::error(
                NAME,
                target_rel,
                format!("missing key `{key}` (present in `{reference}`)"),
            ));
            continue;
        };
        let ref_placeholders = extract_placeholders(ref_val);
        let target_placeholders = extract_placeholders(target_val);
        if ref_placeholders != target_placeholders {
            findings.push(Finding::error(
                NAME,
                target_rel,
                format!(
                    "placeholder mismatch for key `{key}`: expected {ref_placeholders:?}, found {target_placeholders:?}"
                ),
            ));
        }
        if target_val == ref_val
            && !allowed.contains(target_val.as_str())
            && !allowed.contains(key.as_str())
            && is_suspicious_untranslated(target_val)
        {
            findings.push(Finding::error(
                NAME,
                target_rel,
                format!(
                    "key `{key}` is identical to `{reference}` (`{target_val}`); translate it or add to `allowed-identical`"
                ),
            ));
        }
    }
    for key in target_entries.keys() {
        if !ref_entries.contains_key(key) {
            findings.push(Finding::error(
                NAME,
                target_rel,
                format!("extra key `{key}` (absent in `{reference}`)"),
            ));
        }
    }
}

fn extract_placeholders(value: &str) -> BTreeSet<String> {
    let Some(re) = PLACEHOLDER_RE.as_ref() else {
        return BTreeSet::new();
    };
    re.find_iter(value)
        .map(|matched| matched.as_str().to_owned())
        .collect()
}

fn is_suspicious_untranslated(value: &str) -> bool {
    let stripped = PLACEHOLDER_RE.as_ref().map_or_else(
        || value.to_owned(),
        |re| re.replace_all(value, " ").into_owned(),
    );
    let word_count = stripped
        .split(|ch: char| !ch.is_alphabetic())
        .filter(|word| word.chars().count() >= 2)
        .count();
    word_count >= 2
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;
    use crate::check::{CheckOptions, CheckRequest, run_check};

    fn write_file(root: &Path, rel: &str, content: &str) {
        let path = root.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(path, content).expect("write test file");
    }

    fn run_localization(root: &Path) -> crate::check::CheckReport {
        run_check(&CheckRequest {
            root: root.to_path_buf(),
            rules: vec![NAME.to_owned()],
            options: CheckOptions::default(),
        })
        .expect("run localization check")
    }

    #[test]
    fn no_op_when_unconfigured() {
        let dir = TempDir::new().expect("tempdir");
        let report = run_localization(dir.path());
        assert!(!report.failed);
    }

    #[test]
    fn passes_valid_catalogs_with_allowed_identical() {
        let dir = TempDir::new().expect("tempdir");
        write_file(
            dir.path(),
            CONFIG_FILE,
            r#"
[localization]
reference = "en"
locales = ["en", "de"]
catalogs = ["web/src/i18n/locales/{locale}/*.json"]
allowed-identical = ["Redemut App"]
"#,
        );
        write_file(
            dir.path(),
            "web/src/i18n/locales/en/common.json",
            r#"{"brand": "Redemut App", "greeting": "Hello {{name}}", "single": "OK"}"#,
        );
        write_file(
            dir.path(),
            "web/src/i18n/locales/de/common.json",
            r#"{"brand": "Redemut App", "greeting": "Hallo {{name}}", "single": "OK"}"#,
        );
        let report = run_localization(dir.path());
        assert!(!report.failed, "unexpected failures: {:?}", report.lines);
    }

    #[test]
    fn reports_missing_extra_empty_placeholder_and_untranslated() {
        let dir = TempDir::new().expect("tempdir");
        write_file(
            dir.path(),
            CONFIG_FILE,
            r#"
[localization]
reference = "en"
locales = ["en", "de"]
catalogs = ["locales/{locale}/*.json"]
"#,
        );
        write_file(
            dir.path(),
            "locales/en/common.json",
            r#"{
  "missing_in_de": "Save changes",
  "empty_in_de": "Cancel",
  "bad_placeholder": "Hello {{name}} ({count})",
  "untranslated": "Save your changes now"
}"#,
        );
        write_file(
            dir.path(),
            "locales/de/common.json",
            r#"{
  "empty_in_de": "   ",
  "bad_placeholder": "Hallo {{user}}",
  "untranslated": "Save your changes now",
  "extra_in_de": "Extra"
}"#,
        );
        let report = run_localization(dir.path());
        assert!(report.failed);
        let joined = report.lines.join("\n");
        assert!(joined.contains("missing key `missing_in_de`"), "{joined}");
        assert!(
            joined.contains("empty translation value for key `empty_in_de`"),
            "{joined}"
        );
        assert!(
            joined.contains("placeholder mismatch for key `bad_placeholder`"),
            "{joined}"
        );
        assert!(
            joined.contains("key `untranslated` is identical to `en`"),
            "{joined}"
        );
        assert!(joined.contains("extra key `extra_in_de`"), "{joined}");
    }
}
