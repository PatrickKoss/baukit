//! `flags`: `flags.toml` matches the code. Every flag the code evaluates is declared, every
//! declared flag is used, release flags past their `expires` date fail, defaults fit their type,
//! and the generated files are current. Products without `flags.toml` have no findings.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use anyhow::{Context, Result};
use regex::Regex;

use super::{CheckContext, Finding, Rule, relative, walk};
use crate::{
    generate::flags::{FLAGS_FILE, Flag, FlagKind, FlagsFile, fits, load, rendered, valid_key},
    security_txt::CivilDate,
};

const NAME: &str = "flags";
const SOURCE_EXTENSIONS: &[&str] = &["rs", "ts", "tsx"];
const RUST_FLAGS_CRATE: &str = "baukit_flags";
const TS_FLAGS_PACKAGE: &str = "@baukit/flags-core";

pub struct Flags;

impl Rule for Flags {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let Some(file) = load(context.root)? else {
            return Ok(Vec::new());
        };
        findings(context.root, &file, CivilDate::today()?)
    }
}

/// One evaluation of a flag key found in the code.
struct Usage {
    key: String,
    path: String,
    line: usize,
}

struct Patterns {
    calls: Vec<Regex>,
}

impl Patterns {
    fn new() -> Result<Self> {
        Ok(Self {
            calls: vec![
                Regex::new(r#"useFlag\s*(?:<[^>]*>)?\(\s*['"]([^'"]+)['"]"#)?,
                Regex::new(r#"FlagKey::new\(\s*"([^"]+)""#)?,
                Regex::new(r#"\.(?:evaluate|flag)\s*(?:::<[^>]*>)?\(\s*['"]([^'"]+)['"]"#)?,
            ],
        })
    }
}

fn findings(root: &Path, file: &FlagsFile, today: CivilDate) -> Result<Vec<Finding>> {
    let mut found = declaration_findings(file, today);
    let generated: BTreeSet<String> = rendered_outputs(file);
    let (usages, identifiers) = scan_sources(root, &generated)?;
    let declared: BTreeMap<&str, &Flag> = file
        .flags
        .iter()
        .map(|flag| (flag.key.as_str(), flag))
        .collect();
    for usage in &usages {
        if !declared.contains_key(usage.key.as_str()) {
            found.push(
                Finding::error(
                    NAME,
                    &usage.path,
                    format!("flag `{}` is not declared in {FLAGS_FILE}", usage.key),
                )
                .at_line(usage.line),
            );
        }
    }
    for flag in &file.flags {
        let used = usages.iter().any(|usage| usage.key == flag.key)
            || identifiers.contains(&flag.const_name());
        if !used {
            found.push(error(format!(
                "flag `{}` is declared but no code evaluates it; delete it",
                flag.key
            )));
        }
    }
    if found.is_empty() {
        found.extend(drift_findings(root, file)?);
    }
    Ok(found)
}

fn declaration_findings(file: &FlagsFile, today: CivilDate) -> Vec<Finding> {
    let mut found = Vec::new();
    let mut seen = BTreeSet::new();
    for flag in &file.flags {
        let key = &flag.key;
        if !seen.insert(key.as_str()) {
            found.push(error(format!("flag `{key}` is declared twice")));
        }
        if !valid_key(key) {
            found.push(error(format!(
                "flag `{key}` must start with a lower case letter and hold only a-z, 0-9, `-` and `.`"
            )));
        }
        if !fits(flag.flag_type, &flag.default) {
            found.push(error(format!(
                "flag `{key}` has a default that is not a {:?}",
                flag.flag_type
            )));
        }
        if flag
            .value
            .as_ref()
            .is_some_and(|value| !fits(flag.flag_type, value))
        {
            found.push(error(format!(
                "flag `{key}` has a value that is not a {:?}",
                flag.flag_type
            )));
        }
        if flag.owner.trim().is_empty() || flag.description.trim().is_empty() {
            found.push(error(format!(
                "flag `{key}` needs an owner and a description"
            )));
        }
        found.extend(expiry_finding(flag, today));
    }
    found
}

fn expiry_finding(flag: &Flag, today: CivilDate) -> Option<Finding> {
    let key = &flag.key;
    match flag.expiry() {
        None if flag.kind.needs_expiry() => Some(error(format!(
            "flag `{key}` is a {:?} flag and needs `expires = \"YYYY-MM-DD\"`",
            flag.kind
        ))),
        None => None,
        Some(None) => Some(error(format!(
            "flag `{key}` has an `expires` that is not a YYYY-MM-DD date"
        ))),
        Some(Some(date)) if date < today && flag.kind == FlagKind::Release => Some(error(format!(
            "release flag `{key}` expired on {date}; remove it and the code it guards"
        ))),
        Some(Some(date)) if date < today => Some(Finding::note(
            NAME,
            FLAGS_FILE,
            format!("flag `{key}` passed its expiry date {date}; remove it or move the date"),
        )),
        Some(Some(_)) => None,
    }
}

fn rendered_outputs(file: &FlagsFile) -> BTreeSet<String> {
    file.output
        .rust
        .iter()
        .chain(&file.output.typescript)
        .cloned()
        .collect()
}

/// Flag keys the code evaluates, and every upper-case identifier outside the generated files.
fn scan_sources(
    root: &Path,
    generated: &BTreeSet<String>,
) -> Result<(Vec<Usage>, BTreeSet<String>)> {
    let patterns = Patterns::new()?;
    let identifier = Regex::new(r"\b[A-Z][A-Z0-9_]*\b")?;
    let sources = walk::files(root, |path| {
        path.extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| SOURCE_EXTENSIONS.contains(&extension))
    })?;
    let mut usages = Vec::new();
    let mut identifiers = BTreeSet::new();
    for path in sources {
        let shown = relative(root, &path);
        if generated.contains(&shown) {
            continue;
        }
        let text = fs::read_to_string(&path)
            .with_context(|| format!("could not read {}", path.display()))?;
        identifiers.extend(
            identifier
                .find_iter(&text)
                .map(|found| found.as_str().to_owned()),
        );
        if !text.contains(RUST_FLAGS_CRATE) && !text.contains(TS_FLAGS_PACKAGE) {
            continue;
        }
        for pattern in &patterns.calls {
            for captures in pattern.captures_iter(&text) {
                let (Some(whole), Some(key)) = (captures.get(0), captures.get(1)) else {
                    continue;
                };
                let line = text
                    .get(..whole.start())
                    .map_or(1, |before| before.lines().count().max(1));
                usages.push(Usage {
                    key: key.as_str().to_owned(),
                    path: shown.clone(),
                    line,
                });
            }
        }
    }
    Ok((usages, identifiers))
}

fn drift_findings(root: &Path, file: &FlagsFile) -> Result<Vec<Finding>> {
    let mut found = Vec::new();
    for (path, content) in rendered(file)? {
        let current = fs::read_to_string(root.join(&path)).ok();
        if current.as_deref() != Some(content.as_str()) {
            found.push(Finding::error(
                NAME,
                path,
                "is out of date with flags.toml; run `baukit generate flags`",
            ));
        }
    }
    Ok(found)
}

fn error(message: String) -> Finding {
    Finding::error(NAME, FLAGS_FILE, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TODAY: (i64, u8, u8) = (2026, 12, 11);

    fn today() -> CivilDate {
        let (year, month, day) = TODAY;
        CivilDate::new(year, month, day).unwrap()
    }

    fn product(flags_toml: &str, sources: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(FLAGS_FILE), flags_toml).unwrap();
        for (path, text) in sources {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        dir
    }

    fn messages(dir: &tempfile::TempDir) -> Vec<String> {
        let file = load(dir.path()).unwrap().unwrap();
        findings(dir.path(), &file, today())
            .unwrap()
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    const CHECKOUT: &str = r#"
[[flag]]
key = "new-checkout"
type = "boolean"
default = false
owner = "payments"
expires = "2027-03-01"
kind = "release"
description = "Serves the new checkout."
"#;

    const RUST_USE: &str = "use baukit_flags::FlagPort;\nasync fn run(flags: &impl FlagPort) {\n    flags.evaluate(\"new-checkout\", false, &ctx).await;\n}\n";

    #[test]
    fn a_declared_and_used_flag_passes() {
        let dir = product(CHECKOUT, &[("src/lib.rs", RUST_USE)]);
        assert_eq!(messages(&dir), Vec::<String>::new());
    }

    #[test]
    fn a_generated_constant_counts_as_a_use() {
        let toml = format!("[output]\nrust = \"src/flags.rs\"\n{CHECKOUT}");
        let dir = product(
            &toml,
            &[(
                "src/main.rs",
                "fn main() { let _ = flags::NEW_CHECKOUT; }\n",
            )],
        );
        let file = load(dir.path()).unwrap().unwrap();
        crate::generate::flags::generate_flags(dir.path(), false).unwrap();
        assert!(findings(dir.path(), &file, today()).unwrap().is_empty());
    }

    #[test]
    fn an_undeclared_key_fails_at_its_line() {
        let source = "import { useFlag } from '@baukit/flags-core/react';\n\nconst a = useFlag('new-checkout', false);\nconst b = useFlag('dark-mode', false);\n";
        let dir = product(CHECKOUT, &[("web/src/app.tsx", source)]);
        assert_eq!(
            messages(&dir),
            ["flags: web/src/app.tsx:4: flag `dark-mode` is not declared in flags.toml"]
        );
    }

    #[test]
    fn an_unused_flag_fails() {
        let dir = product(CHECKOUT, &[("src/lib.rs", "fn main() {}\n")]);
        assert_eq!(
            messages(&dir),
            [
                "flags: flags.toml: flag `new-checkout` is declared but no code evaluates it; delete it"
            ]
        );
    }

    #[test]
    fn an_expired_release_flag_fails_and_an_expired_kill_switch_is_a_note() {
        let toml = CHECKOUT.replace("2027-03-01", "2026-12-10")
            + r#"
[[flag]]
key = "search-off"
type = "boolean"
default = false
owner = "search"
expires = "2026-01-01"
kind = "ops-killswitch"
description = "Turns search off."
"#;
        let source = format!(
            "{RUST_USE}fn other(f: &impl baukit_flags::FlagPort) {{ f.evaluate(\"search-off\", false, &c); }}\n"
        );
        let dir = product(&toml, &[("src/lib.rs", &source)]);
        assert_eq!(
            messages(&dir),
            [
                "flags: flags.toml: release flag `new-checkout` expired on 2026-12-10; remove it and the code it guards",
                "flags: flags.toml: note: flag `search-off` passed its expiry date 2026-01-01; remove it or move the date",
            ]
        );
    }

    #[test]
    fn a_release_flag_needs_an_expiry_and_a_default_of_its_type() {
        let toml = CHECKOUT
            .replace("expires = \"2027-03-01\"\n", "")
            .replace("default = false", "default = \"no\"");
        let dir = product(&toml, &[("src/lib.rs", RUST_USE)]);
        assert_eq!(
            messages(&dir),
            [
                "flags: flags.toml: flag `new-checkout` has a default that is not a Boolean",
                "flags: flags.toml: flag `new-checkout` is a Release flag and needs `expires = \"YYYY-MM-DD\"`",
            ]
        );
    }

    #[test]
    fn a_stale_generated_file_fails() {
        let toml = format!("[output]\nflagd = \"deploy/flags.json\"\n{CHECKOUT}");
        let dir = product(
            &toml,
            &[("src/lib.rs", RUST_USE), ("deploy/flags.json", "{}")],
        );
        assert_eq!(
            messages(&dir),
            [
                "flags: deploy/flags.json: is out of date with flags.toml; run `baukit generate flags`"
            ]
        );
    }

    #[test]
    fn codegen_renders_typed_constants_literal_types_and_the_flagd_file() {
        let toml = CHECKOUT.to_owned()
            + r#"
[[flag]]
key = "checkout.copy"
type = "string"
default = "Pay now"
value = "Buy"
owner = "payments"
kind = "permission"
description = "Button copy."
"#;
        let file: FlagsFile = toml::from_str(&toml).unwrap();
        let rust = crate::generate::flags::render_rust(&file).unwrap();
        assert!(rust.contains(
            "pub const NEW_CHECKOUT: FlagKey<bool> = FlagKey::new(\"new-checkout\", false);"
        ));
        assert!(rust.contains(
            "pub const CHECKOUT_COPY: FlagKey<&str> = FlagKey::new(\"checkout.copy\", \"Pay now\");"
        ));
        let typescript = crate::generate::flags::render_typescript(&file).unwrap();
        assert!(typescript.contains("export type FlagKey = 'new-checkout' | 'checkout.copy';"));
        assert!(typescript.contains("  'checkout.copy': 'Pay now',"));
        let flagd: serde_json::Value =
            serde_json::from_str(&crate::generate::flags::render_flagd(&file).unwrap()).unwrap();
        assert_eq!(flagd["flags"]["new-checkout"]["defaultVariant"], "off");
        assert_eq!(
            flagd["flags"]["checkout.copy"]["variants"],
            serde_json::json!({"default": "Pay now", "served": "Buy"})
        );
        assert_eq!(flagd["flags"]["checkout.copy"]["defaultVariant"], "served");
    }

    #[test]
    fn a_product_without_flags_toml_has_no_findings() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load(dir.path()).unwrap().is_none());
    }
}
