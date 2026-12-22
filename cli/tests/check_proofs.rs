use std::{fmt::Write as _, fs, path::Path, process::Command};

use anyhow::{Context, Result};

const CLEAN_EXIT: i32 = 0;
const FINDINGS_EXIT: i32 = 1;
const KERNEL: &str = "backend/crates/shop-domain/src/limits.rs";
const OTHER: &str = "backend/crates/shop-domain/src/other.rs";
const MUTANT: &str =
    "Mutant: crates/shop-domain/src/limits.rs: `requested.min(50)` -> `requested.min(51)`";

fn check(root: &Path) -> Result<(i32, String)> {
    let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(["check", "proofs", "--root"])
        .arg(root)
        .output()?;
    let code = output.status.code().context("baukit was killed")?;
    Ok((code, String::from_utf8(output.stdout)?))
}

fn write(root: &Path, path: &str, text: &str) -> Result<()> {
    let path = root.join(path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, text)?;
    Ok(())
}

fn harness(name: &str, body: &str) -> String {
    format!(
        "    /// K-01: a page has at most 50 rows.\n    /// Bounds: none.\n    /// Guards: shop_domain::limits::page\n    /// {MUTANT}\n    #[kani::proof]\n    fn {name}() {{\n        {body}\n    }}\n"
    )
}

/// A product whose kernel file ends with `proofs` in a `cfg(kani)` module.
fn product(proofs: &str) -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir()?;
    write(root.path(), "baukit.toml", "schema_version = 1\n")?;
    write(
        root.path(),
        "scripts/quality-gate.sh",
        "cargo kani --version\ncargo kani -p shop-domain\n",
    )?;
    write(
        root.path(),
        "backend/crates/shop-domain/Cargo.toml",
        "[package]\nname = \"shop-domain\"\n",
    )?;
    write(
        root.path(),
        "backend/crates/shop-domain/src/lib.rs",
        "pub mod limits;\npub mod other;\n",
    )?;
    write(
        root.path(),
        KERNEL,
        &format!(
            "pub fn page(requested: usize) -> usize {{\n    requested.min(50)\n}}\n\n#[cfg(kani)]\nmod proofs {{\n    use super::*;\n\n{proofs}}}\n"
        ),
    )?;
    Ok(root)
}

fn assert_finding(root: &Path, expected: &str) -> Result<()> {
    let (code, stdout) = check(root)?;
    assert_eq!(code, FINDINGS_EXIT, "{stdout}");
    assert!(stdout.contains(expected), "{stdout}");
    Ok(())
}

#[test]
fn a_harness_that_runs_production_code_passes() -> Result<()> {
    for body in [
        "assert!(page(kani::any()) <= 50);",
        "assert!(super::page(kani::any()) <= 50);",
        "fn page(rows: usize) -> usize { super::page(rows) }\n        assert!(page(kani::any()) <= 50);",
        "assert!(crate::limits::page(kani::any()) <= 50);",
        "assert!(bounded(kani::any()));\n    }\n    fn bounded(rows: usize) -> bool {\n        page(rows) <= 50",
    ] {
        let root = product(&harness("bounded_page", body))?;
        let (code, stdout) = check(root.path())?;
        assert_eq!(code, CLEAN_EXIT, "{body}: {stdout}");
    }
    Ok(())
}

#[test]
fn a_stale_guard_fails() -> Result<()> {
    let proofs = harness("bounded_page", "assert!(page(kani::any()) <= 50);")
        .replace("limits::page", "limits::renamed");
    assert_finding(
        product(&proofs)?.path(),
        "`Guards: shop_domain::limits::renamed` names no function",
    )
}

#[test]
fn a_harness_that_calls_a_copy_fails() -> Result<()> {
    const COPY: &str = "fn page(requested: usize) -> usize { requested.min(50) }";
    let in_module = format!(
        "{}    {COPY}\n",
        harness("bounded_page", "assert!(page(kani::any()) <= 50);")
    );
    let in_body = harness(
        "bounded_page",
        &format!("{COPY}\n        assert!(page(kani::any()) <= 50);"),
    );
    let imported = format!(
        "    use crate::other::page;\n{}",
        harness("bounded_page", "assert!(page(kani::any()) <= 50);")
    );
    let renamed = format!(
        "    use crate::other as limits;\n{}",
        harness("bounded_page", "assert!(limits::page(kani::any()) <= 50);")
    );
    for proofs in [in_module, in_body, imported, renamed] {
        let root = product(&proofs)?;
        write(root.path(), OTHER, &format!("pub {COPY}\n"))?;
        assert_finding(
            root.path(),
            "bounded_page: `Guards: shop_domain::limits::page`, but neither the harness nor a helper in its file calls it",
        )
        .with_context(|| proofs.clone())?;
    }
    Ok(())
}

#[test]
fn a_ninth_harness_fails() -> Result<()> {
    let mut proofs = String::new();
    for index in 0..8 {
        write!(
            proofs,
            "{}",
            harness(&format!("page_{index}"), "page(kani::any());")
        )?;
    }
    let (code, stdout) = check(product(&proofs)?.path())?;
    assert_eq!(code, CLEAN_EXIT, "{stdout}");
    proofs.push_str(&harness("page_8", "page(kani::any());"));
    assert_finding(
        product(&proofs)?.path(),
        "9 Kani harnesses, at most 8 are allowed",
    )
}

/// A model in `models/<directory>/` with the header every model needs.
fn model(directory: &str, name: &str) -> String {
    bare_model(name).replace(
        "EXTENDS",
        &format!(
            "\\* Guards: {KERNEL}\n\\* Mutant: models/{directory}/{name}.tla: `Init == x = 0` -> `Init == x = 1`\nEXTENDS"
        ),
    )
}

fn bare_model(name: &str) -> String {
    format!(
        "---- MODULE {name} ----\nEXTENDS Naturals\nVARIABLES x\nInit == x = 0\nNext == x' = x\n====\n"
    )
}

fn trace(name: &str) -> String {
    format!("---- MODULE {name}Trace ----\nEXTENDS {name}, Sequences\nVARIABLE l\n====\n")
}

#[test]
fn other_kinds_have_caps_too() -> Result<()> {
    let root = product("")?;
    for index in 0..7 {
        write(
            root.path(),
            &format!("backend/fuzz/fuzz_targets/t{index}.rs"),
            "fuzz_target!(|data: &[u8]| {});\n",
        )?;
    }
    for name in ["Jobs", "Sync", "Orders"] {
        write(
            root.path(),
            &format!("models/{name}/{name}.tla"),
            &model(name, name),
        )?;
        write(
            root.path(),
            &format!("models/{name}/{name}Trace.tla"),
            &trace(name),
        )?;
    }
    assert_finding(root.path(), "7 fuzz targets, at most 6 are allowed")?;
    assert_finding(root.path(), "3 TLA+ models, at most 2 are allowed")
}

#[test]
fn a_product_model_needs_a_header() -> Result<()> {
    let root = product("")?;
    write(
        root.path(),
        "models/Writes/Writes.tla",
        &model("Writes", "Writes"),
    )?;
    write(
        root.path(),
        "models/Writes/Receipt.tla",
        &model("Writes", "Receipt"),
    )?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, CLEAN_EXIT, "{stdout}");

    write(
        root.path(),
        "models/Writes/Receipt.tla",
        &bare_model("Receipt"),
    )?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, FINDINGS_EXIT, "{stdout}");
    for missing in ["no `Guards:` line", "no `Mutant:` line"] {
        assert!(stdout.contains(missing), "{stdout}");
    }
    assert!(stdout.contains("models/Writes/Receipt.tla"), "{stdout}");
    assert!(!stdout.contains("models/Writes/Writes.tla"), "{stdout}");
    assert!(!stdout.contains("plan id"), "{stdout}");
    Ok(())
}

#[test]
fn a_model_gap_without_a_reason_fails() -> Result<()> {
    let root = product("")?;
    let path = "models/Jobs/Jobs.tla";
    let gap = format!("\\* Omits: {KERNEL}::page");
    let with = |line: &str| model("Jobs", "Jobs").replace("EXTENDS", &format!("{line}\nEXTENDS"));
    write(root.path(), path, &with(&format!("{gap} (reads only)")))?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, CLEAN_EXIT, "{stdout}");
    write(root.path(), path, &with(&gap))?;
    assert_finding(
        root.path(),
        "malformed header line `Omits: backend/crates/shop-domain/src/limits.rs::page`",
    )
}

/// Bundling protocols into one directory under a module that instances them does not hide them.
#[test]
fn protocols_bundled_in_one_directory_count_one_by_one() -> Result<()> {
    let root = product("")?;
    for name in ["Imports", "Refunds", "Sync"] {
        write(
            root.path(),
            &format!("models/Writes/{name}.tla"),
            &model("Writes", name),
        )?;
    }
    write(
        root.path(),
        "models/Writes/Writes.tla",
        "---- MODULE Writes ----\nVARIABLES a, b\nImport == INSTANCE Imports\nRefund == INSTANCE Refunds\nSync == INSTANCE Sync WITH x <- b\n====\n",
    )?;
    write(
        root.path(),
        "models/Writes/WritesTrace.tla",
        &trace("Writes"),
    )?;
    assert_finding(root.path(), "3 TLA+ models, at most 2 are allowed")
}

#[test]
fn a_model_that_baukit_ships_does_not_count_toward_the_cap() -> Result<()> {
    let root = product("")?;
    for name in ["Jobs", "Sync"] {
        write(
            root.path(),
            &format!("models/{name}/{name}.tla"),
            &model(name, name),
        )?;
    }
    write(
        root.path(),
        "models/protocols.toml",
        "[[protocol]]\nname = \"export-lease\"\ntable = \"exports\"\nmodel = \"baukit:Lease\"\ntest = \"backend/tests/exports.rs#leases\"\n",
    )?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, CLEAN_EXIT, "{stdout}");
    Ok(())
}

#[test]
fn a_raised_cap_with_a_reason_admits_more_and_is_named() -> Result<()> {
    let root = product("")?;
    for name in ["Jobs", "Sync", "Orders"] {
        write(
            root.path(),
            &format!("models/{name}/{name}.tla"),
            &model(name, name),
        )?;
    }
    write(
        root.path(),
        "baukit.toml",
        "schema_version = 1\n[proofs.caps]\ntla_models = 3\nreason = \"three independent payment protocols\"\n",
    )?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, CLEAN_EXIT, "{stdout}");
    assert!(
        stdout.contains(
            "`[proofs.caps] tla_models = 3` (default 2): three independent payment protocols"
        ),
        "{stdout}"
    );
    Ok(())
}

#[test]
fn a_raised_cap_without_a_reason_fails() -> Result<()> {
    let root = product("")?;
    write(
        root.path(),
        "baukit.toml",
        "schema_version = 1\n[proofs.caps]\ntla_models = 6\n",
    )?;
    assert_finding(
        root.path(),
        "`[proofs.caps] tla_models = 6` raises the default of 2 without a `reason`",
    )
}

#[test]
fn a_harness_without_a_lane_that_runs_it_fails() -> Result<()> {
    let root = product(&harness("bounded_page", "page(kani::any());"))?;
    write(
        root.path(),
        "scripts/quality-gate.sh",
        "# cargo kani -p shop-domain\ncargo kani --version\n",
    )?;
    assert_finding(root.path(), "no script or workflow runs `cargo kani`")
}

#[test]
fn a_verus_twin_needs_an_equivalence_test() -> Result<()> {
    let root = product("")?;
    let header = format!(
        "/// V-01: a page is bounded.\n/// Guards: shop_domain::limits::page\n/// {MUTANT}\n"
    );
    write(
        root.path(),
        "backend/verus/Cargo.toml",
        "[package]\nname = \"shop-verus\"\n",
    )?;
    write(
        root.path(),
        "backend/verus/src/lib.rs",
        &format!("verus! {{\n{header}pub fn page(n: usize) -> usize {{ n }}\n}}\n"),
    )?;
    assert_finding(
        root.path(),
        "no equivalence test compares this Verus twin with production for V-01",
    )?;
    write(
        root.path(),
        "backend/verus/equivalence/tests/page.rs",
        &format!(
            "{header}#[test]\nfn same() {{ assert_eq!(shop_verus::page(1), shop_domain::limits::page(1)); }}\n"
        ),
    )?;
    let (code, stdout) = check(root.path())?;
    assert_eq!(code, CLEAN_EXIT, "{stdout}");
    Ok(())
}

#[test]
fn baukit_itself_passes() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .context("cli has no parent directory")?;
    let (code, stdout) = check(root)?;
    assert_eq!(code, CLEAN_EXIT, "{stdout}");
    Ok(())
}
