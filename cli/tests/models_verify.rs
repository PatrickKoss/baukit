#![cfg(all(test, unix))]
//! `baukit models verify` on a small product: a lease whose paired test writes one trace per run.
//! A stand-in `trace-check.sh` plays TLC. It rejects a second `Grab` without a `Drop` and calls a
//! line with an empty state invalid, so the tests run without Java; the `model-traces` gate step
//! runs the real one.
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use anyhow::{Result, ensure};

const CLEAN_EXIT: i32 = 0;
const FINDINGS_EXIT: i32 = 1;
const USAGE_EXIT: i32 = 2;

const TRACE_CHECK: &str = r#"#!/bin/sh
[ "$#" -gt 0 ] || set -- "$(dirname "$0")"/*/traces
status=0
for dir in "$@"; do
    for file in "$dir"/*.ndjson; do
        line=$(awk '/"event":"Grab"/ { if (held) { print NR; exit } held = 1 } /"event":"Drop"/ { held = 0 }' "$file")
        got="${line:+rejected at line $line}"
        damaged=$(awk '/"state":[{][}]/ { print NR; exit }' "$file")
        [ -z "$damaged" ] || { line=$damaged; got="invalid at line $line: missing state keys"; }
        got=${got:-accepted}
        want=accepted
        case $file in *_rejected_at_*) want="rejected at line ${file##*_}"; want=${want%.ndjson} ;; esac
        if [ "$got" = "$want" ]; then
            printf 'ok    %s (%s)\n' "$file" "$got"
        else
            printf 'FAIL  %s: expected %s, got %s\n' "$file" "$want" "$got"
            [ -z "$line" ] || printf 'line %s: %s\n' "$line" "$(sed -n "${line}p" "$file")"
            status=1
        fi
    done
done
exit $status
"#;

const SPEC: &str = "---- MODULE LeaseTrace ----\nIsGrab ==\n    /\\ IsEvent(\"Grab\")\nIsDrop ==\n    /\\ IsEvent(\"Drop\")\n====\n";

const LEASE: &str = r#"const MODEL: &str = "Lease";
const CHECKS_HOLDER: bool = true;
const RECORDS_HOLDER: bool = true;
pub fn grab() {
    trace_event!(sink, model: MODEL, node: "n", event: "Grab", args: {}, state: {});
}
pub fn release() {
    trace_event!(sink, model: MODEL, node: "n", event: "Drop", args: {}, state: {});
}
"#;

/// Reads the product's source, so a change there changes the trace as it would in a real test.
const PAIRED: &str = r#"set -eu
source=crates/lease/src/lib.rs
event() { sed -n "s/.*event: \"\($1[A-Za-z]*\)\".*/\1/p" "$source"; }
mkdir -p "$BAUKIT_TRACE_DIR/Lease"
out=$BAUKIT_TRACE_DIR/Lease/two-holders-1.ndjson
seq=0
state='{"held":1}'
if grep -q 'RECORDS_HOLDER: bool = false' "$source"; then state='{}'; fi
emit() {
    seq=$((seq + 1))
    printf '{"v":1,"model":"Lease","seq":%s,"clock":%s,"node":"n","event":"%s","args":{},"state":%s}\n' \
        "$seq" "$seq" "$1" "$state" >>"$out"
}
emit "$(event G)"
grep -q 'CHECKS_HOLDER: bool = false' "$source" && emit "$(event G)"
emit "$(event D)"
"#;

const DECLARATION: &str = r#"[[paired]]
model = "Lease"
command = ["sh", "crates/lease/tests/paired.sh"]
mutant = { file = "crates/lease/src/lib.rs", old = "CHECKS_HOLDER: bool = true", new = "CHECKS_HOLDER: bool = false" }
"#;

const SOURCE: &str = "crates/lease/src/lib.rs";
const PAIRED_TEST: &str = "crates/lease/tests/paired.sh";
const DECLARATION_PATH: &str = "models/verify.toml";

struct Product(tempfile::TempDir);

impl Product {
    fn empty() -> Result<Self> {
        let product = Self(tempfile::tempdir()?);
        product.write("models/README.md", "# Models\n")?;
        Ok(product)
    }

    fn with_lease() -> Result<Self> {
        let product = Self::empty()?;
        for (path, text) in [
            ("models/trace-check.sh", TRACE_CHECK),
            ("models/Lease/LeaseTrace.tla", SPEC),
            (
                "models/Lease/traces/one_holder.ndjson",
                "{\"event\":\"Grab\"}\n",
            ),
            (
                "models/Lease/traces/two_holders_rejected_at_2.ndjson",
                "{\"event\":\"Grab\"}\n{\"event\":\"Grab\"}\n",
            ),
            (DECLARATION_PATH, DECLARATION),
            ("crates/lease/Cargo.toml", "[package]\nname = \"lease\"\n"),
            (SOURCE, LEASE),
            (PAIRED_TEST, PAIRED),
            (
                "crates/lease/tests/trace.rs",
                "#[test]\nfn writes() {\n    let run = TraceRun::new(\"lease\", 1);\n}\n",
            ),
        ] {
            product.write(path, text)?;
        }
        let git = Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(product.path())
            .status()?;
        ensure!(git.success(), "git init failed");
        Ok(product)
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn write(&self, path: &str, text: &str) -> Result<()> {
        let path = self.path().join(path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        Ok(fs::write(path, text)?)
    }

    fn replace(&self, path: &str, old: &str, new: &str) -> Result<()> {
        let text = fs::read_to_string(self.path().join(path))?;
        ensure!(text.contains(old), "{path} does not hold {old}");
        self.write(path, &text.replace(old, new))
    }

    /// Makes the paired test add a line to the returned file on each run.
    fn record_runs(&self) -> Result<PathBuf> {
        let runs = self.path().join("runs");
        self.write(
            PAIRED_TEST,
            &format!("echo run >>'{}'\n{PAIRED}", runs.display()),
        )?;
        Ok(runs)
    }

    fn verify(&self, arguments: &[&str]) -> Result<Output> {
        Ok(Command::new(env!("CARGO_BIN_EXE_baukit"))
            .args(["models", "verify"])
            .args(arguments)
            .current_dir(self.path())
            .env("TLA2TOOLS_JAR", "unused-by-the-stand-in.jar")
            .env("BAUKIT_GATE_COUNTS", self.path().join("counts"))
            .output()?)
    }

    fn counts(&self) -> Result<String> {
        Ok(fs::read_to_string(self.path().join("counts"))?)
    }
}

fn assert_outcome(output: &Output, code: i32, wanted: &str) {
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.status.code(), Some(code), "{text}");
    assert!(text.contains(wanted), "no `{wanted}` in: {text}");
}

#[test]
fn a_product_whose_code_follows_the_model_passes() -> Result<()> {
    let product = Product::with_lease()?;
    let output = product.verify(&[])?;
    assert_outcome(&output, CLEAN_EXIT, "Lease: 2 lines in 1 traces");
    assert_outcome(
        &output,
        CLEAN_EXIT,
        "two_holders_rejected_at_2.ndjson (rejected at line 2)",
    );
    assert!(product.counts()?.contains("checked 2 trace lines"));
    Ok(())
}

#[test]
fn a_product_without_a_model_has_nothing_to_check() -> Result<()> {
    let product = Product::empty()?;
    assert_outcome(&product.verify(&[])?, CLEAN_EXIT, "nothing to check");
    assert_eq!(
        product.counts()?,
        "empty no model under models/ has a trace spec\n"
    );
    Ok(())
}

#[test]
fn a_renamed_event_fails_the_name_check() -> Result<()> {
    let product = Product::with_lease()?;
    product.replace(SOURCE, "event: \"Grab\"", "event: \"Gain\"")?;
    assert_outcome(&product.verify(&[])?, FINDINGS_EXIT, "Grab");
    Ok(())
}

#[test]
fn a_paired_test_that_writes_no_trace_fails() -> Result<()> {
    let product = Product::with_lease()?;
    product.write(PAIRED_TEST, "exit 0\n")?;
    assert_outcome(&product.verify(&[])?, FINDINGS_EXIT, "wrote no Lease line");
    Ok(())
}

#[test]
fn a_failing_paired_test_fails_even_when_its_trace_is_accepted() -> Result<()> {
    let product = Product::with_lease()?;
    product.write(PAIRED_TEST, &format!("{PAIRED}exit 3\n"))?;
    assert_outcome(
        &product.verify(&[])?,
        FINDINGS_EXIT,
        "`sh crates/lease/tests/paired.sh` failed",
    );
    Ok(())
}

#[test]
fn a_trace_spec_without_a_paired_test_fails() -> Result<()> {
    let product = Product::with_lease()?;
    product.write(DECLARATION_PATH, "")?;
    assert_outcome(
        &product.verify(&[])?,
        FINDINGS_EXIT,
        "Lease: models/verify.toml declares no paired test",
    );
    Ok(())
}

#[test]
fn a_bug_in_the_code_fails_on_the_rejected_trace() -> Result<()> {
    let product = Product::with_lease()?;
    product.replace(
        SOURCE,
        "CHECKS_HOLDER: bool = true",
        "CHECKS_HOLDER: bool = false",
    )?;
    assert_outcome(
        &product.verify(&[])?,
        FINDINGS_EXIT,
        "got rejected at line 2",
    );
    Ok(())
}

#[test]
fn a_rejected_paired_trace_leaves_no_ok_line_for_the_rule() -> Result<()> {
    let product = Product::with_lease()?;
    product.replace(
        SOURCE,
        "CHECKS_HOLDER: bool = true",
        "CHECKS_HOLDER: bool = false",
    )?;
    let output = product.verify(&[])?;
    assert_outcome(
        &output,
        FINDINGS_EXIT,
        "event names: ok\npaired traces: failed\ngolden traces: ok\n",
    );
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(!text.contains("model-traces: ok"), "{text}");
    Ok(())
}

#[test]
fn a_golden_trace_with_another_verdict_fails() -> Result<()> {
    let product = Product::with_lease()?;
    product.write(
        "models/Lease/traces/two_holders.ndjson",
        "{\"event\":\"Grab\"}\n{\"event\":\"Grab\"}\n",
    )?;
    assert_outcome(
        &product.verify(&[])?,
        FINDINGS_EXIT,
        "expected accepted, got rejected at line 2",
    );
    Ok(())
}

#[test]
fn files_of_one_directory_merge_when_they_are_one_run() -> Result<()> {
    let product = Product::with_lease()?;
    let line = |seq: u32, event: &str| {
        format!(
            "{{\"v\":1,\"model\":\"Lease\",\"seq\":{seq},\"clock\":{seq},\"node\":\"n\",\"event\":\"{event}\",\"args\":{{}},\"state\":{{\"held\":1}}}}"
        )
    };
    let paired = format!(
        "mkdir -p \"$BAUKIT_TRACE_DIR/run\"\nprintf '%s\\n' '{}' '{}' >\"$BAUKIT_TRACE_DIR/run/a.ndjson\"\nprintf '%s\\n' '{}' >\"$BAUKIT_TRACE_DIR/run/b.ndjson\"\n",
        line(1, "Grab"),
        line(3, "Grab"),
        line(2, "Drop")
    );
    product.write(PAIRED_TEST, &paired)?;
    assert_outcome(
        &product.verify(&[])?,
        FINDINGS_EXIT,
        "got rejected at line 2",
    );
    product.replace(
        DECLARATION_PATH,
        "mutant =",
        "runs = \"directory\"\nmutant =",
    )?;
    assert_outcome(
        &product.verify(&[])?,
        CLEAN_EXIT,
        "Lease: 3 lines in 1 traces",
    );
    Ok(())
}

#[test]
fn the_model_rejects_the_declared_mutant_and_the_working_tree_stays_as_it_was() -> Result<()> {
    let product = Product::with_lease()?;
    assert_outcome(&product.verify(&["--mutants"])?, CLEAN_EXIT, "(rejected)");
    assert_eq!(fs::read_to_string(product.path().join(SOURCE))?, LEASE);
    assert_eq!(product.counts()?, "checked 1 model mutants\n");
    Ok(())
}

#[test]
fn a_mutant_the_model_accepts_survives() -> Result<()> {
    let product = Product::with_lease()?;
    product.replace(
        DECLARATION_PATH,
        "new = \"CHECKS_HOLDER: bool = false\"",
        "new = \"CHECKS_HOLDER: bool = !false\"",
    )?;
    assert_outcome(&product.verify(&["--mutants"])?, FINDINGS_EXIT, "SURVIVED");
    Ok(())
}

#[test]
fn a_recorder_without_a_key_fails_once_before_any_mutant() -> Result<()> {
    let product = Product::with_lease()?;
    product.replace(
        SOURCE,
        "RECORDS_HOLDER: bool = true",
        "RECORDS_HOLDER: bool = false",
    )?;
    product.write(DECLARATION_PATH, &format!("{DECLARATION}{DECLARATION}"))?;
    let runs = product.record_runs()?;
    let output = product.verify(&["--mutants"])?;
    assert_outcome(
        &output,
        FINDINGS_EXIT,
        "Lease: the traces of `sh crates/lease/tests/paired.sh` are invalid without a mutant, so its mutants were not judged\n",
    );
    assert_outcome(&output, FINDINGS_EXIT, "got invalid at line 1");
    let text = String::from_utf8_lossy(&output.stdout);
    assert_eq!(text.matches("ERROR").count(), 1, "{text}");
    assert!(!text.contains("(rejected)"), "{text}");
    assert_eq!(fs::read_to_string(runs)?, "run\n");
    assert_eq!(product.counts()?, "checked 0 model mutants\n");
    Ok(())
}

#[test]
fn a_paired_test_that_fails_after_an_accepted_trace_judges_no_mutant() -> Result<()> {
    let product = Product::with_lease()?;
    product.write(PAIRED_TEST, &format!("{PAIRED}exit 3\n"))?;
    let output = product.verify(&["--mutants"])?;
    assert_outcome(
        &output,
        FINDINGS_EXIT,
        "`sh crates/lease/tests/paired.sh` fails without a mutant and ended with exit status: 3, so its mutants were not judged",
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("(rejected)"));
    Ok(())
}

#[test]
fn a_paired_test_with_two_mutants_runs_once_without_one() -> Result<()> {
    let product = Product::with_lease()?;
    product.write(DECLARATION_PATH, &format!("{DECLARATION}{DECLARATION}"))?;
    let runs = product.record_runs()?;
    assert_outcome(&product.verify(&["--mutants"])?, CLEAN_EXIT, "(rejected)");
    assert_eq!(fs::read_to_string(runs)?, "run\nrun\nrun\n");
    Ok(())
}

#[test]
fn a_mutant_that_damages_the_recording_is_no_rejection() -> Result<()> {
    let product = Product::with_lease()?;
    product.write(
        DECLARATION_PATH,
        &DECLARATION.replace("CHECKS_HOLDER", "RECORDS_HOLDER"),
    )?;
    let output = product.verify(&["--mutants"])?;
    assert_outcome(&output, FINDINGS_EXIT, "the mutant damaged the recording");
    assert_outcome(&output, FINDINGS_EXIT, "got invalid at line 1");
    Ok(())
}

#[test]
fn a_rejected_trace_next_to_an_invalid_one_is_no_rejection() -> Result<()> {
    let product = Product::with_lease()?;
    let damaged = r#"if grep -q 'CHECKS_HOLDER: bool = false' "$source"; then
    state='{}'
    out=$BAUKIT_TRACE_DIR/Lease/two-holders-2.ndjson
    emit "$(event G)"
fi
"#;
    product.write(PAIRED_TEST, &format!("{PAIRED}{damaged}"))?;
    let output = product.verify(&["--mutants"])?;
    assert_outcome(&output, FINDINGS_EXIT, "got rejected at line 2");
    assert_outcome(&output, FINDINGS_EXIT, "the mutant damaged the recording");
    Ok(())
}

#[test]
fn a_mutant_whose_text_moved_on_is_an_error() -> Result<()> {
    let product = Product::with_lease()?;
    product.replace(SOURCE, "CHECKS_HOLDER", "CHECKS_OWNER")?;
    assert_outcome(
        &product.verify(&["--mutants"])?,
        USAGE_EXIT,
        "occurs 0 times, not once",
    );
    Ok(())
}

#[test]
fn a_mutant_that_stops_the_paired_test_before_its_first_event_is_an_error() -> Result<()> {
    let product = Product::with_lease()?;
    product.write(
        PAIRED_TEST,
        &format!("grep -q 'CHECKS_HOLDER: bool = true' {SOURCE} || exit 1\n{PAIRED}"),
    )?;
    assert_outcome(
        &product.verify(&["--mutants"])?,
        FINDINGS_EXIT,
        "the paired test wrote no trace",
    );
    Ok(())
}

#[test]
fn a_paired_test_that_never_starts_is_not_blamed_on_the_mutant() -> Result<()> {
    let product = Product::with_lease()?;
    product.write(PAIRED_TEST, "jest-that-is-not-installed\n")?;
    assert_outcome(
        &product.verify(&["--mutants"])?,
        FINDINGS_EXIT,
        "`sh crates/lease/tests/paired.sh` writes no trace without a mutant and ended with exit status: 127",
    );
    Ok(())
}

#[test]
fn a_trace_check_that_breaks_down_is_no_rejection_of_the_mutant() -> Result<()> {
    let product = Product::with_lease()?;
    product.write(
        "models/trace-check.sh",
        "#!/bin/sh\necho 'java: not found'\nexit 1\n",
    )?;
    assert_outcome(
        &product.verify(&["--mutants"])?,
        USAGE_EXIT,
        "Lease: no verdict on the traces",
    );
    Ok(())
}

#[test]
fn a_paired_test_without_a_command_is_an_error() -> Result<()> {
    let product = Product::with_lease()?;
    product.write(
        DECLARATION_PATH,
        "[[paired]]\nmodel = \"Lease\"\ncommand = []\n",
    )?;
    assert_outcome(
        &product.verify(&[])?,
        USAGE_EXIT,
        "models/verify.toml: the paired test of Lease has no command",
    );
    Ok(())
}
