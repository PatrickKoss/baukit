use std::{fs, path::Path};

use anyhow::Result;

use super::*;
use crate::check::{CheckConfig, CheckOptions};

fn write_file(root: &Path, relative: &str, content: &str) -> Result<()> {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, content)?;
    Ok(())
}

fn product(extra_inputs: &[&str], with_auth: bool) -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir()?;
    let inputs = extra_inputs
        .iter()
        .map(|entry| format!("\"{entry}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let auth_line = if with_auth { "auth = \"oidc\"\n" } else { "" };
    write_file(
        root.path(),
        "baukit.toml",
        &format!(
            r#"schema_version = 1
template_version = "0.55.0"

[app]
name = "sample"

[capabilities]
backend = {with_auth}
mobile = false
web = true
{auth_line}
[dependencies.baukit]
source = "registry"
version = "0.55.0"

[openapi]
schema = "backend/openapi.json"
consumers = ["generated/openapi.d.ts"]

[web.image]
extra_inputs = [{inputs}]
"#
        ),
    )?;
    write_file(root.path(), "web/Dockerfile", "FROM scratch\n")?;
    write_file(
        root.path(),
        "web/tsconfig.json",
        r#"{ "include": ["src", "csp", "*.config.ts"] }"#,
    )?;
    write_file(
        root.path(),
        "web/package.json",
        r#"{ "scripts": { "build": "tsc --noEmit && vite build" } }"#,
    )?;
    Ok(root)
}

fn run_rule(root: &Path) -> Result<Vec<Finding>> {
    let config = CheckConfig::default();
    WebImageInputs.run(&CheckContext {
        root,
        config: &config,
        options: CheckOptions::default(),
    })
}

struct Case {
    name: &'static str,
    file: &'static str,
    source: &'static str,
    extra_inputs: &'static [&'static str],
    expected_findings: usize,
    expected_line: Option<usize>,
    expected_snippet: Option<&'static str>,
}

const CASES: &[Case] = &[
    Case {
        name: "static import uncovered",
        file: "web/src/app.ts",
        source: "import { x } from '../../shared/x.ts';\n",
        extra_inputs: &[],
        expected_findings: 1,
        expected_line: Some(1),
        expected_snippet: Some("add `shared/x.ts` to `[web.image] extra_inputs`"),
    },
    Case {
        name: "side-effect import uncovered",
        file: "web/src/app.ts",
        source: "import '../../shared/polyfill.js';\n",
        extra_inputs: &[],
        expected_findings: 1,
        expected_line: Some(1),
        expected_snippet: Some("shared/polyfill.js"),
    },
    Case {
        name: "export from uncovered",
        file: "web/src/app.ts",
        source: "export { x } from '../../shared/x.ts';\n",
        extra_inputs: &[],
        expected_findings: 1,
        expected_line: Some(1),
        expected_snippet: Some("shared/x.ts"),
    },
    Case {
        name: "type-only import uncovered",
        file: "web/src/app.ts",
        source: "import type { User } from '../../shared/types.ts';\n",
        extra_inputs: &[],
        expected_findings: 1,
        expected_line: Some(1),
        expected_snippet: Some("shared/types.ts"),
    },
    Case {
        name: "dynamic import uncovered",
        file: "web/src/app.ts",
        source: "export const load = () => import('../../shared/lazy.ts');\n",
        extra_inputs: &[],
        expected_findings: 1,
        expected_line: Some(1),
        expected_snippet: Some("shared/lazy.ts"),
    },
    Case {
        name: "new URL with import.meta.url uncovered",
        file: "web/src/app.ts",
        source: "export const u = new URL('../../shared/data.json', import.meta.url);\n",
        extra_inputs: &[],
        expected_findings: 1,
        expected_line: Some(1),
        expected_snippet: Some("shared/data.json"),
    },
    Case {
        name: "regex with quote before import",
        file: "web/src/app.ts",
        source: "const re = /'/;\nimport { x } from '../../shared/x.ts';\n",
        extra_inputs: &[],
        expected_findings: 1,
        expected_line: Some(2),
        expected_snippet: Some("shared/x.ts"),
    },
    Case {
        name: "covered by exact extra_inputs entry",
        file: "web/src/app.ts",
        source: "import { x } from '../../shared/x.ts';\n",
        extra_inputs: &["shared/x.ts"],
        expected_findings: 0,
        expected_line: None,
        expected_snippet: None,
    },
    Case {
        name: "covered by listed parent folder",
        file: "web/src/app.ts",
        source: "import { x } from '../../generated/deep/x.ts';\n",
        extra_inputs: &["generated/"],
        expected_findings: 0,
        expected_line: None,
        expected_snippet: None,
    },
    Case {
        name: "prefix-only folder name is not covered",
        file: "web/src/app.ts",
        source: "import { x } from '../../generated-old/x.ts';\n",
        extra_inputs: &["generated"],
        expected_findings: 1,
        expected_line: Some(1),
        expected_snippet: Some("generated-old/x.ts"),
    },
    Case {
        name: "fixed image inputs are covered",
        file: "web/src/app.test.ts",
        source: "import limits from '../../limits.json';\nimport budget from '../../tests/fixtures/resource-budget-measurements-v1.json';\n",
        extra_inputs: &[],
        expected_findings: 0,
        expected_line: None,
        expected_snippet: None,
    },
    Case {
        name: "inside web/ is covered",
        file: "web/src/pages/home.ts",
        source: "import { x } from '../../csp/origins.ts';\nimport { y } from '../app.ts';\n",
        extra_inputs: &[],
        expected_findings: 0,
        expected_line: None,
        expected_snippet: None,
    },
    Case {
        name: "package import is ignored",
        file: "web/src/app.ts",
        source: "import React from 'react';\nimport { auth } from '@baukit/auth-web';\nimport fs from 'node:fs';\n",
        extra_inputs: &[],
        expected_findings: 0,
        expected_line: None,
        expected_snippet: None,
    },
    Case {
        name: "comments and string literals are ignored",
        file: "web/src/app.ts",
        source: "// import '../../shared/a.ts';\n/* import '../../shared/b.ts'; */\nconst s = \"import '../../shared/c.ts'\";\nconst from = '../../shared/d.ts';\n",
        extra_inputs: &[],
        expected_findings: 0,
        expected_line: None,
        expected_snippet: None,
    },
];

#[test]
fn table_of_import_kinds_and_coverage_cases() -> Result<()> {
    for case in CASES {
        let root = product(case.extra_inputs, false)?;
        write_file(root.path(), case.file, case.source)?;
        let found = run_rule(root.path())?;
        assert_eq!(
            found.len(),
            case.expected_findings,
            "case `{}`: {found:?}",
            case.name
        );
        if let Some(snippet) = case.expected_snippet {
            let rendered = found[0].to_string();
            assert!(
                rendered.contains(snippet),
                "case `{}`: `{rendered}` missing `{snippet}`",
                case.name
            );
            assert!(
                rendered.contains("baukit generate dockerfile"),
                "case `{}`: `{rendered}` missing regenerate instruction",
                case.name
            );
            assert_eq!(found[0].line, case.expected_line, "case `{}`", case.name);
        }
    }
    Ok(())
}

#[test]
fn jsx_apostrophe_does_not_hide_following_imports() -> Result<()> {
    let root = product(&[], false)?;
    write_file(
        root.path(),
        "web/src/App.tsx",
        "export const A = () => <p>don't</p>;\nconst b = await import('../../outside/x.json');\nconst c = await import(\"../../outside/y.json\");\n",
    )?;
    let found = run_rule(root.path())?;
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(found[0].line, Some(2));
    assert_eq!(found[1].line, Some(3));
    Ok(())
}

#[test]
fn tsconfig_with_comments_and_trailing_comma_includes_its_folder() -> Result<()> {
    let root = product(&[], false)?;
    write_file(
        root.path(),
        "web/tsconfig.json",
        "{\n  // comment\n  \"include\": [\"src\",],\n}\n",
    )?;
    write_file(
        root.path(),
        "web/src/app.ts",
        "import { x } from '../../shared/x.ts';\n",
    )?;
    let found = run_rule(root.path())?;
    assert_eq!(found.len(), 1);
    Ok(())
}

#[test]
fn auth_product_covers_openapi_consumer() -> Result<()> {
    let root = product(&[], true)?;
    write_file(
        root.path(),
        "web/src/account.test.ts",
        "import type { paths } from '../../generated/openapi';\nimport type { components } from '../../generated/openapi.d.ts';\n",
    )?;
    assert!(run_rule(root.path())?.is_empty());
    Ok(())
}

#[test]
fn respects_e2e_tsconfig_in_build_script() -> Result<()> {
    let root = product(&[], false)?;
    write_file(
        root.path(),
        "web/e2e/tsconfig.json",
        r#"{ "include": ["."] }"#,
    )?;
    write_file(
        root.path(),
        "web/e2e/smoke.spec.ts",
        "import { x } from '../../shared/e2e-helper.ts';\n",
    )?;
    assert!(run_rule(root.path())?.is_empty());

    write_file(
        root.path(),
        "web/package.json",
        r#"{ "scripts": { "build": "tsc --noEmit && tsc --noEmit -p e2e/tsconfig.json && vite build" } }"#,
    )?;
    let found = run_rule(root.path())?;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].path.as_deref(), Some("web/e2e/smoke.spec.ts"));
    Ok(())
}

#[test]
fn skips_when_web_dockerfile_or_web_capability_is_absent() -> Result<()> {
    let root = product(&[], false)?;
    write_file(
        root.path(),
        "web/src/app.ts",
        "import { x } from '../../shared/x.ts';\n",
    )?;
    fs::remove_file(root.path().join("web/Dockerfile"))?;
    assert!(run_rule(root.path())?.is_empty());
    Ok(())
}
