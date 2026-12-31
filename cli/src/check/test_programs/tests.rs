use std::fs;

use anyhow::{Context, Result};

use super::*;
use crate::check::{CheckConfig, CheckOptions, Severity};

const PACKAGE: &str = "[package]\nname = \"app\"\n";
const MANUAL: &str = "[package]\nname = \"app\"\nautotests = false\n\n[[test]]\nname = \"integration\"\npath = \"tests/integration.rs\"\n";
const ROOT: &str = "tests/integration.rs";

fn findings(root: &Path) -> Result<Vec<Finding>> {
    let config = CheckConfig::default();
    TestPrograms.run(&CheckContext {
        root,
        config: &config,
        options: CheckOptions::default(),
    })
}

/// Files of the crate `backend/crates/app`, or of a path below the repository with a leading `/`.
pub(super) fn product(manifest: &str, files: &[(&str, &str)]) -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir()?;
    let crate_dir = root.path().join("backend/crates/app");
    for (file, text) in files.iter().copied().chain([("Cargo.toml", manifest)]) {
        let path = match file.strip_prefix('/') {
            Some(file) => root.path().join(file),
            None => crate_dir.join(file),
        };
        fs::create_dir_all(path.parent().context("a file has a directory")?)?;
        fs::write(path, text)?;
    }
    Ok(root)
}

/// The files the rule reports, relative to the crate where they lie in it.
fn never_compiled(manifest: &str, files: &[(&str, &str)]) -> Result<Vec<String>> {
    let root = product(manifest, files)?;
    findings(root.path())?
        .into_iter()
        .map(|finding| {
            assert_eq!(finding.severity, Severity::Error);
            assert!(finding.message.contains("is never compiled"), "{finding}");
            let path = finding.path.context("a finding has a path")?;
            Ok(path
                .strip_prefix("backend/crates/app/")
                .unwrap_or(&path)
                .to_owned())
        })
        .collect()
}

fn numbered(count: usize) -> Vec<String> {
    (0..count)
        .map(|index| format!("tests/t{index}.rs"))
        .collect()
}

fn empty(files: &[String]) -> Vec<(&str, &str)> {
    files.iter().map(|file| (file.as_str(), "")).collect()
}

fn declared(count: usize) -> String {
    let targets: String = (0..count)
        .map(|index| format!("[[test]]\nname = \"d{index}\"\npath = \"../../tests/d{index}.rs\"\n"))
        .collect();
    format!("{PACKAGE}{targets}")
}

#[test]
fn ten_programs_pass_and_eleven_are_a_note() -> Result<()> {
    assert!(findings(product(&declared(10), &[])?.path())?.is_empty());
    let root = product(&declared(11), &[])?;
    let found = findings(root.path())?;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].severity, Severity::Note);
    assert_eq!(
        found[0].to_string(),
        "test-programs: backend/crates/app/Cargo.toml: note: links 11 integration test \
         programs, more than 10; declare the files as modules of one `tests/main.rs`"
    );
    Ok(())
}

#[test]
fn files_cargo_discovers_count_and_their_modules_do_not() -> Result<()> {
    let mut names = numbered(9);
    names.push("tests/flows/main.rs".to_owned());
    let mut files = empty(&names);
    files[0].1 = "mod support;";
    files.push(("tests/support/mod.rs", ""));
    assert!(findings(product(PACKAGE, &files)?.path())?.is_empty());
    files.push(("tests/last.rs", ""));
    assert_eq!(findings(product(PACKAGE, &files)?.path())?.len(), 1);
    Ok(())
}

#[test]
fn a_declared_file_counts_once_and_autotests_false_stops_discovery() -> Result<()> {
    let renamed = format!("{PACKAGE}[[test]]\nname = \"renamed\"\npath = \"tests/t0.rs\"\n");
    let files = numbered(10);
    assert!(findings(product(&renamed, &empty(&files))?.path())?.is_empty());
    let files = numbered(11);
    let modules: String = (0..11).map(|index| format!("mod t{index};\n")).collect();
    let mut files = empty(&files);
    files.push((ROOT, &modules));
    assert!(findings(product(MANUAL, &files)?.path())?.is_empty());
    Ok(())
}

#[test]
fn a_file_no_mod_names_fails_without_discovery() -> Result<()> {
    let root = product(
        MANUAL,
        &[(ROOT, "mod a;"), ("tests/a.rs", ""), ("tests/b.rs", "")],
    )?;
    let found: Vec<String> = findings(root.path())?
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        found,
        [
            "test-programs: backend/crates/app/tests/b.rs: is never compiled, no test target and no `mod` line names it; add the `mod` line or delete the file"
        ]
    );
    Ok(())
}

#[test]
fn with_discovery_a_file_in_a_subdirectory_still_needs_a_mod() -> Result<()> {
    let files = [
        ("tests/api.rs", "mod support;"),
        ("tests/support/mod.rs", ""),
        ("tests/support/forgotten.rs", ""),
        ("tests/flows/main.rs", "mod step;"),
        ("tests/flows/step.rs", ""),
        ("tests/flows/gone.rs", ""),
        ("tests/lonely/mod.rs", ""),
    ];
    assert_eq!(
        never_compiled(PACKAGE, &files)?,
        [
            "tests/flows/gone.rs",
            "tests/lonely/mod.rs",
            "tests/support/forgotten.rs"
        ]
    );
    Ok(())
}

#[test]
fn every_way_to_name_a_module_counts() -> Result<()> {
    let root = r##"
        mod beside;
        pub(crate) mod directory;
        #[cfg(windows)]
        mod other_platform;
        #[cfg(all(unix, feature = "x"))]
        #[path = "elsewhere/named.rs"]
        pub(super) mod named;
        #[cfg_attr(windows, path = "elsewhere/windows.rs")]
        mod conditional;
        mod inline {
            mod inner;
            #[path = "renamed.rs"]
            mod other;
        }
        #[path = "threads"]
        mod moved { mod local; }
        cfg_if! { if #[cfg(unix)] { mod in_macro; } }
        mod r#async;
        include!("included.rs");
    "##;
    let files = [
        (ROOT, root),
        ("tests/beside.rs", "mod nested;"),
        ("tests/beside/nested.rs", ""),
        ("tests/directory/mod.rs", "mod child;"),
        ("tests/directory/child.rs", "mod grandchild;"),
        ("tests/directory/child/grandchild.rs", ""),
        ("tests/other_platform.rs", ""),
        ("tests/elsewhere/named.rs", "mod sibling;"),
        ("tests/elsewhere/sibling.rs", ""),
        ("tests/elsewhere/windows.rs", ""),
        ("tests/conditional.rs", ""),
        ("tests/inline/inner.rs", ""),
        ("tests/inline/renamed.rs", ""),
        ("tests/threads/local.rs", ""),
        ("tests/in_macro.rs", ""),
        ("tests/async.rs", ""),
        ("tests/included.rs", ""),
    ];
    assert_eq!(never_compiled(MANUAL, &files)?, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_file_in_the_wrong_directory_is_not_the_module() -> Result<()> {
    let files = [
        (
            ROOT,
            "mod a; // mod commented;\nconst TEXT: &str = \"mod quoted;\";",
        ),
        ("tests/a.rs", "mod nested;"),
        ("tests/a/nested.rs", ""),
        ("tests/nested.rs", ""),
        ("tests/commented.rs", ""),
        ("tests/quoted.rs", ""),
    ];
    assert_eq!(
        never_compiled(MANUAL, &files)?,
        ["tests/commented.rs", "tests/nested.rs", "tests/quoted.rs"]
    );
    Ok(())
}

#[test]
fn a_target_with_its_own_path_brings_its_tests_directory() -> Result<()> {
    let manifest = "[package]\nname = \"app\"\nautotests = false\n[[test]]\nname = \"integration\"\npath = \"../../tests/main.rs\"\n[[test]]\nname = \"plain\"\n";
    let files = [
        ("/backend/tests/main.rs", "mod a;"),
        ("/backend/tests/a.rs", ""),
        ("/backend/tests/b.rs", ""),
        ("tests/plain.rs", ""),
    ];
    assert_eq!(never_compiled(manifest, &files)?, ["backend/tests/b.rs"]);
    Ok(())
}

#[test]
fn a_file_used_by_other_targets_or_crates_counts() -> Result<()> {
    let files = [
        (
            "src/lib.rs",
            "#[cfg(test)]\n#[path = \"../tests/support/rows.rs\"]\nmod rows;",
        ),
        ("tests/support/rows.rs", ""),
        (
            "examples/seed.rs",
            "#[path = \"../tests/support/seed.rs\"]\nmod seed;",
        ),
        ("tests/support/seed.rs", ""),
        (
            "/backend/crates/other/Cargo.toml",
            "[package]\nname = \"other\"\n",
        ),
        (
            "/backend/crates/other/tests/api.rs",
            "#[path = \"../../app/tests/support/shared.rs\"]\nmod shared;",
        ),
        ("tests/support/shared.rs", ""),
    ];
    assert_eq!(never_compiled(PACKAGE, &files)?, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_folder_the_code_reads_as_data_passes() -> Result<()> {
    let root = r#"
        fn cases() { trybuild::TestCases::new().compile_fail("tests/ui/*.rs"); }
        const SAMPLE: &str = include_str!("samples/bad.rs");
        fn fixtures() { root().join("tests").join("fixtures"); }
    "#;
    let files = [
        (ROOT, root),
        ("tests/ui/wrong_type.rs", ""),
        ("tests/samples/bad.rs", ""),
        ("tests/fixtures/deep/input.rs", "not rust \""),
        (
            "tests/product/Cargo.toml",
            "[package]\nname = \"fixture\"\n",
        ),
        ("tests/product/src/orphan.rs", ""),
    ];
    assert_eq!(never_compiled(MANUAL, &files)?, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_string_does_not_excuse_a_folder_of_modules_or_a_url() -> Result<()> {
    let root = r#"
        mod support;
        const HELP: &str = "tests/support/rows.rs";
        fn call() { get("/orders/list"); connect("postgres"); }
    "#;
    let files = [
        (ROOT, root),
        ("tests/support/mod.rs", ""),
        ("tests/support/rows.rs", ""),
        ("tests/orders/list.rs", ""),
        ("tests/postgres/rows.rs", ""),
    ];
    assert_eq!(
        never_compiled(MANUAL, &files)?,
        [
            "tests/orders/list.rs",
            "tests/postgres/rows.rs",
            "tests/support/rows.rs"
        ]
    );
    Ok(())
}

#[test]
fn a_program_that_is_no_rust_is_named() -> Result<()> {
    let root = product(MANUAL, &[(ROOT, "mod a; }"), ("tests/a.rs", "")])?;
    let found: Vec<String> = findings(root.path())?
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(found.len(), 2);
    assert!(
        found[0]
            .contains("tests/integration.rs: cannot be read as Rust, so its modules are unknown"),
        "{found:?}"
    );
    Ok(())
}

#[test]
fn a_source_file_that_no_target_reaches_is_dead_code() -> Result<()> {
    let root = product(
        PACKAGE,
        &[
            ("src/lib.rs", "mod orders;"),
            ("src/orders.rs", "mod totals;"),
            ("src/orders/totals.rs", ""),
            ("src/orders/discounts.rs", ""),
        ],
    )?;
    let found: Vec<String> = findings(root.path())?
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        found,
        [
            "test-programs: backend/crates/app/src/orders/discounts.rs: is dead code, no `mod` line leads to it from a library, a binary or any other target; add the `mod` line or delete the file"
        ]
    );
    Ok(())
}

fn dead_code(manifest: &str, files: &[(&str, &str)]) -> Result<Vec<String>> {
    let root = product(manifest, files)?;
    findings(root.path())?
        .into_iter()
        .map(|finding| {
            assert!(finding.message.contains("is dead code"), "{finding}");
            let path = finding.path.context("a finding has a path")?;
            Ok(path
                .strip_prefix("backend/crates/app/")
                .unwrap_or(&path)
                .to_owned())
        })
        .collect()
}

#[test]
fn every_kind_of_target_reaches_source_files() -> Result<()> {
    let manifest = "[package]\nname = \"app\"\nbuild = \"src/build/main.rs\"\n[lib]\npath = \"src/app.rs\"\n[[bin]]\nname = \"tool\"\npath = \"src/tools/tool.rs\"\n";
    let files = [
        ("src/app.rs", "#[cfg(test)]\nmod app_tests;"),
        ("src/app_tests.rs", ""),
        ("src/build/main.rs", "mod codegen;"),
        ("src/build/codegen.rs", ""),
        ("src/tools/tool.rs", ""),
        ("src/bin/seed.rs", ""),
        ("src/bin/worker/main.rs", "mod queue;"),
        ("src/bin/worker/queue.rs", ""),
        ("src/bin/worker/old.rs", ""),
        ("benches/load.rs", "#[path = \"../src/rows.rs\"]\nmod rows;"),
        ("src/rows.rs", ""),
    ];
    assert_eq!(dead_code(manifest, &files)?, ["src/bin/worker/old.rs"]);
    Ok(())
}

#[test]
fn a_source_file_that_a_build_script_or_a_macro_reads_passes() -> Result<()> {
    let script = r#"
        fn main() {
            println!("cargo:rerun-if-changed=src/schema.rs");
            compile(&format!("{root}/src/grammar/tokens.rs"));
            for query in glob("src/queries/*.rs") {}
        }
    "#;
    let files = [
        ("build.rs", script),
        (
            "src/lib.rs",
            "const STARTER: &str = include_str!(\"starter.rs\");",
        ),
        ("src/starter.rs", ""),
        ("src/schema.rs", ""),
        ("src/grammar/tokens.rs", ""),
        ("src/queries/orders.rs", ""),
        ("src/unrelated.rs", ""),
    ];
    assert_eq!(dead_code(PACKAGE, &files)?, ["src/unrelated.rs"]);
    Ok(())
}

#[test]
fn a_generated_source_file_needs_a_mod_or_an_include() -> Result<()> {
    let script = r#"
        fn main() {
            write(out_dir().join("limits.rs"));
            generate().out_dir("src/generated");
        }
    "#;
    let library = r#"
        include!(concat!(env!("OUT_DIR"), "/limits.rs"));
        include!("generated/api.rs");
        mod not_generated_yet;
    "#;
    let files = [
        ("build.rs", script),
        ("src/lib.rs", library),
        ("src/generated/api.rs", ""),
        ("src/generated/stale.rs", ""),
        ("src/limits.rs", ""),
    ];
    assert_eq!(
        dead_code(PACKAGE, &files)?,
        ["src/generated/stale.rs", "src/limits.rs"]
    );
    Ok(())
}

#[test]
fn a_build_script_does_not_excuse_all_sources_or_those_of_another_crate() -> Result<()> {
    let files = [
        (
            "build.rs",
            "fn main() { watch(\"src\"); watch(\"src/lib.rs\"); watch(\"src/orders/\"); }",
        ),
        ("src/lib.rs", "mod orders;"),
        ("src/orders/mod.rs", ""),
        ("src/orders/old.rs", ""),
        ("src/old.rs", ""),
        (
            "/backend/crates/other/Cargo.toml",
            "[package]\nname = \"other\"\n",
        ),
        ("/backend/crates/other/src/lib.rs", ""),
        ("/backend/crates/other/src/orders/old.rs", ""),
    ];
    assert_eq!(
        dead_code(PACKAGE, &files)?,
        [
            "src/old.rs",
            "src/orders/old.rs",
            "backend/crates/other/src/orders/old.rs"
        ]
    );
    Ok(())
}
