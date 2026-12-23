use std::{fs, path::Path};

use anyhow::Result;

use super::{LoginTheme, page::PAIRS};
use crate::check::{CheckConfig, CheckContext, CheckOptions, Rule};

const PROPERTIES: &str = "keycloak/themes/shop/login/theme.properties";
const STYLES: &str = "keycloak/themes/shop/login/resources/css/shop.css";
const SCRIPT: &str = "keycloak/themes/shop/login/resources/js/theme-preferences.js";
const SHOP: &str = "parent=keycloak.v2\nstyles=css/styles.css css/shop.css\n";
const THEMES: &str = "../templates/backend/__auth__/keycloak/themes";

fn check(files: &[(&str, &str)]) -> Result<Vec<String>> {
    let root = tempfile::tempdir()?;
    for (path, text) in files {
        let file = root.path().join(path);
        fs::create_dir_all(file.parent().unwrap_or(Path::new("")))?;
        fs::write(file, text)?;
    }
    check_in(root.path())
}

fn check_in(root: &Path) -> Result<Vec<String>> {
    let config = CheckConfig::load(root)?;
    let context = CheckContext {
        root,
        config: &config,
        options: CheckOptions::default(),
    };
    Ok(LoginTheme
        .run(&context)?
        .iter()
        .map(ToString::to_string)
        .collect())
}

fn check_styles(css: &str) -> Result<Vec<String>> {
    check(&[(PROPERTIES, SHOP), (STYLES, css)])
}

fn assert_only(findings: &[String], expected: &[&str]) {
    assert_eq!(findings.len(), 1, "{findings:?}");
    for part in expected {
        assert!(findings[0].contains(part), "{part} is not in {findings:?}");
    }
}

#[test]
fn keycloaks_own_theme_and_the_template_themes_are_readable() -> Result<()> {
    assert_eq!(check_styles("")?, Vec::<String>::new());
    let themes = Path::new(env!("CARGO_MANIFEST_DIR")).join(THEMES);
    assert_eq!(check_in(&themes)?, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_faint_required_mark_fails_in_the_mode_that_shows_it() -> Result<()> {
    let mark = ".pf-v5-c-form__label-required";
    let findings = check_styles(&format!(
        ".pf-v5-theme-dark .pf-v5-c-login__main {{ background: #111827; }}\n{mark} {{ color: #c9190b; }}"
    ))?;
    assert_only(
        &findings,
        &[
            "shop.css:2",
            "login-contrast: pair `required-mark` in dark",
            "#c9190b on #111827 has a contrast of 3.06",
        ],
    );
    let findings = check_styles(&format!(
        "{mark} {{ color: #ff9999; }}\n.pf-v5-theme-dark {mark} {{ color: #ffffff; }}"
    ))?;
    assert_only(&findings, &["shop.css:1", "pair `required-mark` in light"]);
    Ok(())
}

#[test]
fn a_waiver_accepts_one_pair_in_one_mode() -> Result<()> {
    let faint = ".pf-v5-c-login__main { background: #808080; }\n#kc-page-title { color: #808080; }";
    let titles = |findings: Vec<String>| -> Vec<String> {
        findings
            .into_iter()
            .filter(|finding| finding.contains("title"))
            .collect()
    };
    let waiver = |pair: &str| {
        format!(
            "[[login-theme.waivers]]\nrule = \"login-contrast\"\npair = \"{pair}\"\nmode = \"light\"\nreason = \"A picture shows the title.\"\n"
        )
    };
    assert_eq!(titles(check_styles(faint)?).len(), 2);
    let with = |css: &str, waiver: &str| {
        check(&[
            (PROPERTIES, SHOP),
            (STYLES, css),
            ("baukit-check.toml", waiver),
        ])
    };
    assert_only(
        &titles(with(faint, &waiver("title"))?),
        &["pair `title` in dark"],
    );
    assert_only(&with("", &waiver("title"))?, &["pair `title` in light"]);
    let error = with("", &waiver("tittle")).expect_err("an unknown pair");
    assert!(format!("{error:#}").contains("unknown pair `tittle`; known pairs: page-heading"));
    Ok(())
}

#[test]
fn the_rule_that_a_browser_applies_decides() -> Result<()> {
    let title = "#kc-page-title";
    for (is_readable, css) in [
        (false, format!("{title} {{ color: #808080; }}")),
        (
            true,
            format!("{title} {{ color: #808080; }} {title} {{ color: inherit; }}"),
        ),
        (
            true,
            format!("{title} {{ color: inherit; }} h1 {{ color: #808080; }}"),
        ),
        (
            false,
            format!("{title} {{ color: inherit; }} h1 {{ color: #808080 !important; }}"),
        ),
        (
            true,
            format!("{title} {{ color: inherit; }} :where({title}) {{ color: #808080; }}"),
        ),
        (
            false,
            format!("html:not(.other) main > div > {title} {{ color: gray; }}"),
        ),
        (true, format!("body > {title} {{ color: gray; }}")),
        (
            true,
            format!("{title}:focus, {title}::before {{ color: gray; }}"),
        ),
        (
            true,
            format!("@media print {{ {title} {{ color: gray; }} }}"),
        ),
        (
            false,
            format!("@media (max-width: 40rem) {{ {title} {{ color: gray; }} }}"),
        ),
        (
            false,
            format!(":root {{ --ink: #808080; }} {title} {{ color: var(--ink, inherit); }}"),
        ),
        (
            false,
            format!("{title} {{ color: var(--missing, #808080); }}"),
        ),
        (true, format!("{title} {{ color: var(--missing); }}")),
        (false, format!("{title} {{ opacity: 0.3; }}")),
        (
            false,
            format!("{title} {{ color: #000; background: rgb(0 0 0 / 80%); }}"),
        ),
        (
            false,
            format!("{title} {{ color: #000; background: linear-gradient(#fff, #222); }}"),
        ),
    ] {
        let findings = check_styles(&format!("@media (prefers-color-scheme: light) {{ {css} }}"))?;
        assert_eq!(findings.is_empty(), is_readable, "{css}: {findings:?}");
        assert!(
            findings
                .iter()
                .all(|finding| finding.contains("pair `title` in light")),
            "{css}: {findings:?}"
        );
    }
    Ok(())
}

#[test]
fn a_mode_from_the_application_needs_the_color_scheme_too() -> Result<()> {
    let properties = format!("{SHOP}scripts=js/theme-preferences.js\n");
    let page = |script: &str| check(&[(PROPERTIES, &properties), (STYLES, ""), (SCRIPT, script)]);
    let findings = page("root.dataset.baukitTheme = mode;")?;
    let title = findings
        .iter()
        .find(|finding| finding.contains("pair `title` in light"));
    assert!(
        title.is_some_and(|finding| finding.contains("#ffffff on #ffffff")
            && finding.contains("the application asks for light on a device set to dark")),
        "{findings:?}"
    );
    assert_eq!(
        page("root.style.colorScheme = mode;")?,
        Vec::<String>::new()
    );
    Ok(())
}

#[test]
fn a_color_that_the_check_cannot_work_out_fails() -> Result<()> {
    for (css, expected) in [
        (
            "\n#kc-page-title { color: oklch(0.4 0.1 20); }",
            "shop.css:2: login-contrast: pair `title` in light: cannot measure",
        ),
        (
            "#kc-page-title { filter: invert(1); }",
            "the check does not measure `filter`",
        ),
        (
            "div + #kc-page-title { color: #808080; }",
            "cannot tell whether `div + #kc-page-title` applies",
        ),
        (
            "@media (orientation: portrait) { #kc-page-title { color: #808080; } }",
            "cannot tell whether `@media (orientation: portrait)` applies",
        ),
        (
            "@import url('brand.css');",
            "shop.css:1: login-contrast: the contrast of the theme `shop` is not certain",
        ),
    ] {
        let findings = check_styles(css)?;
        assert!(
            findings.iter().any(|finding| finding.contains(expected)),
            "{css}: {findings:?}"
        );
        assert!(
            findings.iter().all(|finding| !finding.starts_with("note")),
            "{css}: {findings:?}"
        );
    }
    let findings = check(&[(PROPERTIES, SHOP)])?;
    assert_only(&findings, &["the stylesheet `css/shop.css` does not exist"]);
    Ok(())
}

#[test]
fn what_the_check_leaves_out_is_a_note() -> Result<()> {
    assert_only(
        &check_styles(".login-pf body { background: url(sea.jpg); }")?,
        &["note", "a picture lies behind these texts", "page-heading"],
    );
    assert_only(
        &check_styles("[data-shop-error='true'] { color: #808080; }")?,
        &["note", "a script sets these attributes", "data-shop-error"],
    );
    assert_only(
        &check(&[(PROPERTIES, "parent=other\n")])?,
        &["note", "builds on `other` and not on `keycloak.v2`"],
    );
    Ok(())
}

#[test]
fn a_theme_without_a_stylesheet_takes_the_one_of_its_parent() -> Result<()> {
    let findings = check(&[
        ("themes/base/login/theme.properties", SHOP),
        (
            "themes/base/login/resources/css/shop.css",
            "@media (prefers-color-scheme: light) { #kc-page-title { color: #808080; } }",
        ),
        ("themes/child/login/theme.properties", "parent=base\n"),
        (
            "themes/other/login/theme.properties",
            "parent=base\nstyles=css/styles.css\n",
        ),
    ])?;
    assert_eq!(findings.len(), 2, "{findings:?}");
    assert!(findings.iter().any(|finding| finding.contains("`base`")));
    assert!(findings.iter().any(|finding| finding.contains("`child`")));
    Ok(())
}

#[test]
fn every_pair_has_a_name_of_its_own() {
    let mut names: Vec<&str> = PAIRS.iter().map(|pair| pair.name).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), PAIRS.len());
}
