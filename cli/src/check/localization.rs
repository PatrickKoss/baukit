use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
    sync::LazyLock,
};

use anyhow::{Context, Result};
use globset::{Glob, GlobMatcher};
use regex::Regex;
use serde_json::Value;

use plurals::Group;

use super::{CONFIG_FILE, CheckContext, Finding, Rule, relative, walk};

mod plurals;

const NAME: &str = "localization";
const DEFAULT_REFERENCE: &str = "en";
const LOCALE_TOKEN: &str = "{locale}";
/// Stands for the token in a glob. No file name has this character, and no glob gives it a meaning.
const LOCALE_MARK: &str = "\u{1}";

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
    let ref_matcher = catalog_matcher(pattern, reference)?;
    let target_matchers = targets
        .iter()
        .map(|target| Ok((*target, catalog_matcher(pattern, target)?)))
        .collect::<Result<Vec<_>>>()?;
    let files: Vec<String> = walk::files(root, |path| {
        let path = relative(root, path);
        ref_matcher.is_match(&path)
            || target_matchers
                .iter()
                .any(|(_, matcher)| matcher.is_match(&path))
    })?
    .iter()
    .map(|path| relative(root, path))
    .collect();
    let ref_files: BTreeSet<&str> = files
        .iter()
        .map(String::as_str)
        .filter(|file| ref_matcher.is_match(file))
        .collect();
    if ref_files.is_empty() {
        findings.push(Finding::error(
            NAME,
            CONFIG_FILE,
            format!(
                "no localization catalog files matched `{}`",
                ref_matcher.glob()
            ),
        ));
        return Ok(());
    }
    for (target, matcher) in &target_matchers {
        for file in files.iter().filter(|file| matcher.is_match(file)) {
            report_target_only_file(pattern, file, target, reference, &ref_files, findings);
        }
    }
    for ref_rel in ref_files {
        check_catalog(
            root, pattern, ref_rel, reference, targets, allowed, findings,
        )?;
    }
    Ok(())
}

fn catalog_matcher(pattern: &str, locale: &str) -> Result<GlobMatcher> {
    let glob = pattern.replace(LOCALE_TOKEN, locale);
    Ok(Glob::new(&glob)
        .with_context(|| format!("invalid localization catalog glob `{glob}`"))?
        .compile_matcher())
}

fn report_target_only_file(
    pattern: &str,
    file: &str,
    target: &str,
    reference: &str,
    ref_files: &BTreeSet<&str>,
    findings: &mut Vec<Finding>,
) {
    let Some(ref_rel) = path_for_locale(pattern, file, target, reference) else {
        return;
    };
    if !ref_files.contains(ref_rel.as_str()) {
        findings.push(Finding::error(
            NAME,
            file,
            format!("extra localization catalog file: `{reference}` has no `{ref_rel}`"),
        ));
    }
}

/// One catalog file of one locale.
struct Catalog<'a> {
    locale: &'a str,
    path: String,
    entries: BTreeMap<String, String>,
}

fn check_catalog(
    root: &Path,
    pattern: &str,
    ref_rel: &str,
    reference: &str,
    targets: &[&str],
    allowed: &BTreeSet<&str>,
    findings: &mut Vec<Finding>,
) -> Result<()> {
    let Some(entries) = load_catalog(&root.join(ref_rel), ref_rel, findings)? else {
        return Ok(());
    };
    let reference = Catalog {
        locale: reference,
        path: ref_rel.to_owned(),
        entries,
    };
    let mut translations = Vec::new();
    for locale in targets {
        let Some(path) = path_for_locale(pattern, ref_rel, reference.locale, locale) else {
            findings.push(Finding::error(
                NAME,
                ref_rel,
                format!("could not derive `{locale}` catalog path from pattern `{pattern}`"),
            ));
            continue;
        };
        if let Some(entries) = load_catalog(&root.join(&path), &path, findings)? {
            translations.push(Catalog {
                locale,
                path,
                entries,
            });
        }
    }
    let catalogs = translations.iter().chain([&reference]);
    let groups = plurals::groups(catalogs.map(|catalog| &catalog.entries));
    check_plural_forms(&reference, &reference, &groups, findings);
    for translation in &translations {
        check_plural_forms(&reference, translation, &groups, findings);
        compare_catalogs(&reference, translation, &groups, allowed, findings);
    }
    Ok(())
}

/// The path of the catalog of `to` that belongs to `file`, a catalog of `from`.
fn path_for_locale(pattern: &str, file: &str, from: &str, to: &str) -> Option<String> {
    let glob = Glob::new(&pattern.replace(LOCALE_TOKEN, LOCALE_MARK)).ok()?;
    let locale = format!("({})", regex::escape(from));
    let path = regex::bytes::Regex::new(&glob.regex().replace(LOCALE_MARK, &locale)).ok()?;
    let found = path.captures(file.as_bytes())?;
    let mut translated = String::new();
    let mut end = 0;
    for locale in found.iter().skip(1).flatten() {
        translated.push_str(file.get(end..locale.start())?);
        translated.push_str(to);
        end = locale.end();
    }
    translated.push_str(file.get(end..)?);
    Some(translated)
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

/// Checks that `catalog` has the plural forms of its own language and no others.
fn check_plural_forms(
    reference: &Catalog<'_>,
    catalog: &Catalog<'_>,
    groups: &BTreeSet<Group<'_>>,
    findings: &mut Vec<Finding>,
) {
    let locale = catalog.locale;
    for group in groups
        .iter()
        .filter(|group| has_group(&reference.entries, **group))
    {
        let required = group.required_forms(locale, reference.locale, &reference.entries);
        for key in required.iter().map(|form| group.key(form)) {
            if !catalog.entries.contains_key(&key) {
                findings.push(Finding::error(
                    NAME,
                    &catalog.path,
                    format!("missing key `{key}` (a plural form of `{locale}`)"),
                ));
            }
        }
        for (key, form) in forms_of(&catalog.entries, *group) {
            if !required.contains(form) && !group.is_optional(form) {
                findings.push(Finding::error(
                    NAME,
                    &catalog.path,
                    format!("extra key `{key}` (`{locale}` has no plural form `{form}`)"),
                ));
            }
        }
    }
}

fn forms_of<'a>(
    entries: &'a BTreeMap<String, String>,
    group: Group<'a>,
) -> impl Iterator<Item = (&'a str, &'static str)> {
    entries.keys().filter_map(move |key| {
        let (of, form) = plurals::parse(key)?;
        (of == group).then_some((key.as_str(), form))
    })
}

fn has_group(entries: &BTreeMap<String, String>, group: Group<'_>) -> bool {
    forms_of(entries, group).next().is_some()
}

fn compare_catalogs(
    reference: &Catalog<'_>,
    translation: &Catalog<'_>,
    groups: &BTreeSet<Group<'_>>,
    allowed: &BTreeSet<&str>,
    findings: &mut Vec<Finding>,
) {
    let plural_of = |key| {
        plurals::parse(key)
            .map(|(group, _)| group)
            .filter(|group| groups.contains(group))
    };
    for key in reference.entries.keys() {
        if plural_of(key).is_none() && !translation.entries.contains_key(key) {
            findings.push(Finding::error(
                NAME,
                &translation.path,
                format!("missing key `{key}` (present in `{}`)", reference.locale),
            ));
        }
    }
    for (key, value) in &translation.entries {
        let group = plural_of(key);
        let same = reference.entries.get(key);
        let other = group.and_then(|group| reference.entries.get(&group.key(plurals::OTHER)));
        if let Some(ref_value) = same.or(other) {
            let needs_number = plurals::parse(key)
                .is_some_and(|(group, form)| group.needs_number(translation.locale, form));
            let accepted = match other {
                Some(other) if needs_number => vec![other],
                _ => [Some(ref_value), other].into_iter().flatten().collect(),
            };
            compare_placeholders(translation, key, value, &accepted, findings);
            report_untranslated(
                translation,
                reference.locale,
                (key, value),
                ref_value,
                allowed,
                findings,
            );
        } else if group.is_none_or(|group| !has_group(&reference.entries, group)) {
            findings.push(Finding::error(
                NAME,
                &translation.path,
                format!("extra key `{key}` (absent in `{}`)", reference.locale),
            ));
        }
    }
}

/// Checks that `value` has the placeholders of one of the `accepted` texts.
fn compare_placeholders(
    translation: &Catalog<'_>,
    key: &str,
    value: &str,
    accepted: &[&String],
    findings: &mut Vec<Finding>,
) {
    let mut expected: Vec<_> = accepted
        .iter()
        .map(|text| extract_placeholders(text))
        .collect();
    expected.dedup();
    let found = extract_placeholders(value);
    if !expected.contains(&found) {
        let expected: Vec<_> = expected.iter().map(|set| format!("{set:?}")).collect();
        findings.push(Finding::error(
            NAME,
            &translation.path,
            format!(
                "placeholder mismatch for key `{key}`: expected {}, found {found:?}",
                expected.join(" or ")
            ),
        ));
    }
}

fn report_untranslated(
    translation: &Catalog<'_>,
    reference: &str,
    (key, value): (&str, &str),
    ref_value: &str,
    allowed: &BTreeSet<&str>,
    findings: &mut Vec<Finding>,
) {
    if value == ref_value
        && !allowed.contains(value)
        && !allowed.contains(key)
        && is_suspicious_untranslated(value)
    {
        findings.push(Finding::error(
            NAME,
            &translation.path,
            format!(
                "key `{key}` is identical to `{reference}` (`{value}`); translate it or add to `allowed-identical`"
            ),
        ));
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
allowed-identical = ["Example App"]
"#,
        );
        write_file(
            dir.path(),
            "web/src/i18n/locales/en/common.json",
            r#"{"brand": "Example App", "greeting": "Hello {{name}}", "single": "OK"}"#,
        );
        write_file(
            dir.path(),
            "web/src/i18n/locales/de/common.json",
            r#"{"brand": "Example App", "greeting": "Hallo {{name}}", "single": "OK"}"#,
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

    const COUNTED: &str = r#"{"item_one": "{{count}} file", "item_other": "{{count}} files"}"#;

    /// The findings for `catalogs`, given as locale and content, with `en` as the reference.
    fn findings_for(catalogs: &[(&str, &str)]) -> Vec<String> {
        let dir = TempDir::new().expect("tempdir");
        let locales: Vec<&str> = catalogs.iter().map(|(locale, _)| *locale).collect();
        let config = format!(
            "[localization]\nlocales = {locales:?}\ncatalogs = [\"locales/{{locale}}.json\"]\n"
        );
        write_file(dir.path(), CONFIG_FILE, &config);
        for (locale, content) in catalogs {
            write_file(dir.path(), &format!("locales/{locale}.json"), content);
        }
        let report = run_localization(dir.path());
        let findings: Vec<String> = report
            .lines
            .into_iter()
            .filter(|line| line.contains("locales/"))
            .collect();
        assert_eq!(report.failed, !findings.is_empty(), "{findings:?}");
        findings
    }

    #[track_caller]
    fn assert_one_finding(catalogs: &[(&str, &str)], file: &str, text: &str) {
        let findings = findings_for(catalogs);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(
            findings
                .iter()
                .all(|line| line.contains(file) && line.contains(text)),
            "{findings:?}"
        );
    }

    #[test]
    fn each_language_has_its_own_plural_forms() {
        let spanish = r#"{"item_one": "{{count}} archivo", "item_many": "{{count}} de archivos",
            "item_other": "{{count}} archivos"}"#;
        let japanese = r#"{"item_other": "{{count}}件のファイル"}"#;
        let polish = r#"{"item_one": "{{count}} plik", "item_few": "{{count}} pliki",
            "item_many": "{{count}} plików", "item_other": "{{count}} pliku"}"#;
        let catalogs = [
            ("en", COUNTED),
            ("es-MX", spanish),
            ("ja", japanese),
            ("pl", polish),
        ];
        assert_eq!(findings_for(&catalogs), Vec::<String>::new());
    }

    #[test]
    fn a_missing_form_of_the_own_language_is_reported() {
        let spanish = r#"{"item_one": "{{count}} archivo", "item_other": "{{count}} archivos"}"#;
        assert_one_finding(
            &[("en", COUNTED), ("es", spanish)],
            "locales/es.json",
            "missing key `item_many`",
        );
        assert_one_finding(
            &[
                ("en", r#"{"item_other": "{{count}} files"}"#),
                (
                    "de",
                    r#"{"item_one": "{{count}} Datei", "item_other": "{{count}} Dateien"}"#,
                ),
            ],
            "locales/en.json",
            "missing key `item_one`",
        );
    }

    #[test]
    fn a_form_the_language_lacks_is_reported() {
        let japanese = r#"{"item_one": "{{count}}件", "item_other": "{{count}}件"}"#;
        assert_one_finding(
            &[("en", COUNTED), ("ja", japanese)],
            "locales/ja.json",
            "extra key `item_one`",
        );
        let english = r#"{"item_one": "{{count}} file", "item_few": "{{count}} files",
            "item_other": "{{count}} files"}"#;
        assert_one_finding(
            &[("en", english), ("ja", r#"{"item_other": "{{count}}件"}"#)],
            "locales/en.json",
            "extra key `item_few`",
        );
    }

    #[test]
    fn ordinal_forms_follow_the_ordinal_rules() {
        let english = r#"{"place_ordinal_one": "{{count}}st", "place_ordinal_two": "{{count}}nd",
            "place_ordinal_few": "{{count}}rd", "place_ordinal_other": "{{count}}th"}"#;
        let german = r#"{"place_ordinal_other": "{{count}}."}"#;
        assert_eq!(
            findings_for(&[("en", english), ("de", german)]),
            Vec::<String>::new()
        );
        let german = r#"{"place_ordinal_one": "{{count}}.", "place_ordinal_other": "{{count}}."}"#;
        assert_one_finding(
            &[("en", english), ("de", german)],
            "locales/de.json",
            "extra key `place_ordinal_one`",
        );
    }

    #[test]
    fn a_zero_text_of_the_reference_is_needed_everywhere() {
        let english = r#"{"item_zero": "No files", "item_one": "{{count}} file",
            "item_other": "{{count}} files"}"#;
        assert_one_finding(
            &[("en", english), ("ja", r#"{"item_other": "{{count}}件"}"#)],
            "locales/ja.json",
            "missing key `item_zero`",
        );
    }

    #[test]
    fn a_key_that_only_ends_like_a_plural_form_is_plain() {
        let english = r#"{"step_one": "Start", "reason_other": "Another"}"#;
        assert_eq!(
            findings_for(&[
                ("en", english),
                ("ja", r#"{"step_one": "開始", "reason_other": "その他"}"#),
            ]),
            Vec::<String>::new()
        );
        assert_one_finding(
            &[("en", english), ("ja", r#"{"reason_other": "その他"}"#)],
            "locales/ja.json",
            "missing key `step_one` (present in `en`)",
        );
    }

    #[test]
    fn a_form_the_reference_lacks_compares_with_its_other_form() {
        let english = r#"{"item_one": "One new file", "item_other": "{{count}} new files"}"#;
        let spanish = |many: &str| {
            format!(
                r#"{{"item_one": "Un archivo", "item_many": "{many}", "item_other": "{{{{count}}}} archivos"}}"#
            )
        };
        assert_one_finding(
            &[("en", english), ("es", &spanish("muchos archivos"))],
            "locales/es.json",
            "placeholder mismatch for key `item_many`",
        );
        assert_one_finding(
            &[("en", english), ("es", &spanish("{{count}} new files"))],
            "locales/es.json",
            "key `item_many` is identical to `en`",
        );
    }

    const ONE_WITHOUT_NUMBER: &str =
        r#"{"item_one": "One new file", "item_other": "{{count}} new files"}"#;

    fn russian(one: &str) -> String {
        format!(
            r#"{{"item_one": "{one}", "item_few": "{{{{count}}}} файла",
                "item_many": "{{{{count}}}} файлов", "item_other": "{{{{count}}}} файла"}}"#
        )
    }

    #[test]
    fn a_form_may_have_the_placeholders_of_the_other_form() {
        for german in ["Eine neue Datei", "{{count}} neue Datei"] {
            let german =
                format!(r#"{{"item_one": "{german}", "item_other": "{{{{count}}}} Dateien"}}"#);
            assert_eq!(
                findings_for(&[("en", ONE_WITHOUT_NUMBER), ("de", &german)]),
                Vec::<String>::new()
            );
        }
        assert_eq!(
            findings_for(&[
                ("en", ONE_WITHOUT_NUMBER),
                ("ru", &russian("{{count}} файл"))
            ]),
            Vec::<String>::new()
        );
        let german = r#"{"item_one": "{{name}}", "item_other": "{{count}} Dateien"}"#;
        assert_one_finding(
            &[("en", ONE_WITHOUT_NUMBER), ("de", german)],
            "locales/de.json",
            r#"expected {} or {"{{count}}"}, found {"{{name}}"}"#,
        );
    }

    #[test]
    fn a_one_form_that_stands_for_more_numbers_needs_the_number() {
        assert_one_finding(
            &[("en", ONE_WITHOUT_NUMBER), ("ru", &russian("Один файл"))],
            "locales/ru.json",
            r#"placeholder mismatch for key `item_one`: expected {"{{count}}"}, found {}"#,
        );
    }

    #[test]
    fn every_locale_of_a_pattern_is_replaced() {
        let dir = TempDir::new().expect("tempdir");
        write_file(
            dir.path(),
            CONFIG_FILE,
            "[localization]\nlocales = [\"en\", \"de\"]\ncatalogs = [\"apps/*/{locale}/texts.{locale}.json\"]\n",
        );
        for file in ["en/texts.en", "de/texts.de", "de/texts.en"] {
            write_file(dir.path(), &format!("apps/web/{file}.json"), "{}");
        }
        let report = run_localization(dir.path());
        assert!(!report.failed, "{:?}", report.lines);

        fs::remove_file(dir.path().join("apps/web/en/texts.en.json")).expect("remove");
        write_file(dir.path(), "apps/shop/en/texts.en.json", "{}");
        let joined = run_localization(dir.path()).lines.join("\n");
        assert!(
            joined.contains("`en` has no `apps/web/en/texts.en.json`"),
            "{joined}"
        );
        assert!(joined.contains("apps/shop/de/texts.de.json"), "{joined}");
    }

    #[test]
    fn a_plural_the_reference_lacks_is_extra() {
        let german = r#"{"item_one": "{{count}} Datei", "item_other": "{{count}} Dateien"}"#;
        let findings = findings_for(&[("en", "{}"), ("de", german)]);
        assert_eq!(findings.len(), 2, "{findings:?}");
        assert!(
            findings
                .iter()
                .all(|line| line.contains("(absent in `en`)")),
            "{findings:?}"
        );
    }

    #[test]
    fn a_catalog_file_without_a_reference_file_is_reported() {
        let dir = TempDir::new().expect("tempdir");
        write_file(
            dir.path(),
            CONFIG_FILE,
            "[localization]\nlocales = [\"en\", \"de\"]\ncatalogs = [\"locales/{locale}/*.json\"]\n",
        );
        for file in ["en/common", "de/common", "de/old"] {
            write_file(dir.path(), &format!("locales/{file}.json"), "{}");
        }
        let report = run_localization(dir.path());
        assert!(report.failed);
        let joined = report.lines.join("\n");
        assert!(
            joined.contains("`en` has no `locales/en/old.json`"),
            "{joined}"
        );
        assert!(!joined.contains("common"), "{joined}");
    }
}
