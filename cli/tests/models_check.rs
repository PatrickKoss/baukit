#![cfg(test)]
//! `baukit models check` and `baukit models trace` in a product: `models/` holds no
//! `check.sh` or `trace-check.sh`, so the CLI runs its embedded copies. A stand-in
//! `java` on `PATH` plays TLC and checks that the scripts reach it with the jar, the
//! product's model directory, `BaukitTrace.tla` and the converted trace; the
//! `models` and `model-traces` gate steps run the real TLC.
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result};

const FINDINGS_EXIT: i32 = 1;

/// Answers like TLC. `FAKE_TLC_VERDICT` is `pass` (no error), `violation`, `accepted` (the
/// inverted trace invariant is violated) or `rejected`; in `pass` mode a `_current.cfg` still
/// passes unless `FAKE_TLC_CURRENT` is `violation`.
const FAKE_JAVA: &str = r#"#!/bin/sh
classpath= config= spec=
while [ "$#" -gt 0 ]; do
    case $1 in
        -cp) classpath=$2; shift ;;
        -config) config=$2; shift ;;
        *.tla) spec=$1 ;;
    esac
    shift
done
jar=${classpath%%:*}
[ "$jar" = "$FAKE_TLC_JAR" ] || { echo "wrong jar: $jar"; exit 90; }
[ -f "$spec" ] || { echo "no spec $spec in $(pwd)"; exit 91; }
[ -f "$config" ] || { echo "no config $config in $(pwd)"; exit 92; }
case $classpath in
    *:*)
        lib=$(printf %s "$classpath" | cut -d: -f2)
        generated=$(printf %s "$classpath" | cut -d: -f3)
        [ -f "$lib/BaukitTrace.tla" ] || { echo "no BaukitTrace.tla in $lib"; exit 93; }
        [ -f "$generated/TraceData.tla" ] || { echo "no TraceData.tla in $generated"; exit 94; }
        ;;
esac
case $FAKE_TLC_VERDICT:$config in
    pass:*_current.cfg)
        if [ "${FAKE_TLC_CURRENT:-}" = violation ]; then
            echo 'Error: Invariant Safe is violated.'
            exit 12
        fi
        echo 'No error has been found.'
        ;;
    pass:*) echo 'No error has been found.' ;;
    accepted:*)
        echo 'Error: Invariant TraceIncomplete is violated.'
        exit 12
        ;;
    rejected:*)
        echo '<<"trace cursor", 1>>'
        echo '"trace mismatch 1: status is \"done\" in the trace, the model expects \"running\""'
        echo 'No error has been found.'
        ;;
    *) exit 95 ;;
esac
"#;

struct Product {
    root: tempfile::TempDir,
    bin: PathBuf,
    jar: PathBuf,
}

impl Product {
    fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let bin = root.path().join("fake-bin");
        fs::create_dir_all(&bin)?;
        let java = bin.join("java");
        fs::write(&java, FAKE_JAVA)?;
        make_executable(&java)?;
        let jar = root.path().join("tla2tools.jar");
        fs::write(&jar, "not a jar")?;
        fs::create_dir_all(root.path().join("models"))?;
        fs::write(root.path().join("models/README.md"), "# Models\n")?;
        Ok(Self { root, bin, jar })
    }

    fn path(&self) -> &Path {
        self.root.path()
    }

    fn model(&self, name: &str, files: &[&str]) -> Result<PathBuf> {
        let dir = self.path().join("models").join(name);
        fs::create_dir_all(&dir)?;
        for file in files {
            fs::write(dir.join(file), "---- MODULE x ----\n====\n")?;
        }
        Ok(dir)
    }

    fn baukit(&self, args: &[&str], envs: &[(&str, &str)]) -> Result<(i32, String)> {
        let path = env::var_os("PATH").unwrap_or_default();
        let mut paths = vec![self.bin.clone()];
        paths.extend(env::split_paths(&path));
        let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
            .args(args)
            .current_dir(self.path())
            .env("PATH", env::join_paths(paths)?)
            .env("FAKE_TLC_JAR", &self.jar)
            .env_remove("BAUKIT_TOOLS_DIR")
            .env_remove("FAKE_TLC_CURRENT")
            .envs(envs.iter().copied())
            .output()?;
        Ok((
            output.status.code().context("baukit was killed")?,
            format!(
                "{}{}",
                String::from_utf8(output.stdout)?,
                String::from_utf8(output.stderr)?
            ),
        ))
    }

    fn with_jar<'a>(&'a self, verdict: &'a str) -> Result<[(&'a str, &'a str); 2]> {
        Ok([
            ("TLA2TOOLS_JAR", self.jar.to_str().context("jar path")?),
            ("FAKE_TLC_VERDICT", verdict),
        ])
    }
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

#[test]
fn check_does_nothing_while_models_holds_only_the_readme() -> Result<()> {
    let product = Product::new()?;
    let (code, output) = product.baukit(&["models", "check"], &[])?;
    assert_eq!(code, 0, "{output}");
    assert!(
        output.contains("no models under models; nothing to check"),
        "{output}"
    );
    assert!(!product.path().join(".tools").exists());
    Ok(())
}

#[test]
fn check_runs_the_embedded_script_over_the_product_models() -> Result<()> {
    let product = Product::new()?;
    product.model(
        "Payment",
        &["Payment.tla", "Payment.cfg", "Payment_current.cfg"],
    )?;
    let mut envs = product.with_jar("pass")?.to_vec();
    envs.push(("FAKE_TLC_CURRENT", "violation"));
    let (code, output) = product.baukit(&["models", "check"], &envs)?;
    assert_eq!(code, 0, "{output}");
    assert!(output.contains("ok    Payment/Payment.cfg"), "{output}");
    assert!(
        output.contains("ok    Payment/Payment_current.cfg (expected violation)"),
        "{output}"
    );
    Ok(())
}

#[test]
fn check_fails_when_a_current_config_finds_no_violation() -> Result<()> {
    let product = Product::new()?;
    product.model(
        "Payment",
        &["Payment.tla", "Payment.cfg", "Payment_current.cfg"],
    )?;
    let (code, output) = product.baukit(&["models", "check"], &product.with_jar("pass")?)?;
    assert_eq!(code, FINDINGS_EXIT, "{output}");
    assert!(
        output.contains("FAIL  Payment/Payment_current.cfg expected violation"),
        "{output}"
    );
    Ok(())
}

#[test]
fn check_fails_on_a_model_directory_without_its_spec() -> Result<()> {
    let product = Product::new()?;
    product.model("Payment", &["Payment.cfg"])?;
    let (code, output) = product.baukit(&["models", "check"], &product.with_jar("pass")?)?;
    assert_eq!(code, FINDINGS_EXIT, "{output}");
    assert!(
        output.contains("FAIL  Payment: missing Payment.tla or Payment.cfg"),
        "{output}"
    );
    Ok(())
}

const TRACE_LINE: &str = r#"{"v":1,"model":"Payment","seq":1,"clock":1,"node":"api","event":"Charge","args":{"order":"o1"},"state":{}}"#;

fn trace_product() -> Result<Product> {
    let product = Product::new()?;
    product.model("Payment", &["PaymentTrace.tla", "PaymentTrace.cfg"])?;
    let traces = product.path().join(".traces/Payment");
    fs::create_dir_all(&traces)?;
    fs::write(traces.join("api-0.ndjson"), format!("{TRACE_LINE}\n"))?;
    Ok(product)
}

#[test]
fn trace_accepts_through_the_embedded_script_and_converter() -> Result<()> {
    let product = trace_product()?;
    let (code, output) = product.baukit(
        &["models", "trace", "--collect", ".traces"],
        &product.with_jar("accepted")?,
    )?;
    assert_eq!(code, 0, "{output}");
    assert!(
        output.contains("collected 1 lines into 1 files"),
        "{output}"
    );
    assert!(output.contains("(accepted)"), "{output}");
    Ok(())
}

#[test]
fn trace_reports_the_rejected_line_through_the_embedded_script() -> Result<()> {
    let product = trace_product()?;
    let (code, output) = product.baukit(
        &["models", "trace", "--collect", ".traces"],
        &product.with_jar("rejected")?,
    )?;
    assert_eq!(code, FINDINGS_EXIT, "{output}");
    assert!(
        output.contains("expected accepted, got rejected at line 1"),
        "{output}"
    );
    assert!(output.contains("event: Charge"), "{output}");
    Ok(())
}

#[test]
fn trace_checks_a_baukit_protocol_the_product_has_no_model_for() -> Result<()> {
    let product = Product::new()?;
    let traces = product.path().join(".traces/JobLease");
    fs::create_dir_all(&traces)?;
    let lines: String = ["a", "b"]
        .iter()
        .enumerate()
        .map(|(index, job)| {
            format!(
                r#"{{"v":1,"model":"JobLease","seq":{0},"clock":{0},"node":"w1","event":"Claim","args":{{"job":"{job}"}},"state":{{}}}}"#,
                index + 1
            ) + "\n"
        })
        .collect();
    fs::write(traces.join("w1-0.ndjson"), lines)?;
    let (code, output) = product.baukit(
        &["models", "trace", "--collect", ".traces"],
        &product.with_jar("accepted")?,
    )?;
    assert_eq!(code, 0, "{output}");
    assert!(
        output.contains("collected 2 lines into 2 files"),
        "the embedded JobLeaseTrace.project splits by job: {output}"
    );
    Ok(())
}

#[test]
fn trace_without_collect_checks_the_golden_traces() -> Result<()> {
    let product = trace_product()?;
    let (code, output) = product.baukit(&["models", "trace"], &[])?;
    assert_eq!(code, 0, "{output}");
    assert!(output.contains("no golden traces under models"), "{output}");

    let golden = product.path().join("models/Payment/traces");
    fs::create_dir_all(&golden)?;
    fs::write(golden.join("charge.ndjson"), format!("{TRACE_LINE}\n"))?;
    let (code, output) = product.baukit(&["models", "trace"], &product.with_jar("accepted")?)?;
    assert_eq!(code, 0, "{output}");
    assert!(
        output.contains("ok    Payment/traces/charge.ndjson (accepted)"),
        "{output}"
    );
    let (code, output) = product.baukit(&["models", "trace"], &product.with_jar("rejected")?)?;
    assert_eq!(code, FINDINGS_EXIT, "{output}");
    Ok(())
}

const JOB_LEASE_LINE: &str = r#"{"v":1,"model":"JobLease","seq":1,"clock":1,"node":"w1","event":"Claim","args":{"job":"a"},"state":{}}"#;

fn product_with_traces(model: &str, line: &str) -> Result<Product> {
    let product = Product::new()?;
    let traces = product.model(model, &[])?.join("traces");
    fs::create_dir_all(&traces)?;
    fs::write(traces.join("claim.ndjson"), format!("{line}\n"))?;
    Ok(product)
}

#[test]
fn golden_traces_of_a_baukit_model_are_checked_against_the_spec_of_baukit() -> Result<()> {
    let product = product_with_traces("JobLease", JOB_LEASE_LINE)?;
    for command in ["trace", "verify"] {
        let (code, output) =
            product.baukit(&["models", command], &product.with_jar("accepted")?)?;
        assert_eq!(code, 0, "{command}: {output}");
        assert!(
            output.contains("ok    JobLease/traces/claim.ndjson (accepted)"),
            "{command}: {output}"
        );
        let (code, output) =
            product.baukit(&["models", command], &product.with_jar("rejected")?)?;
        assert_eq!(code, FINDINGS_EXIT, "{command}: {output}");
        assert!(
            output.contains(
                "JobLease/traces/claim.ndjson: expected accepted, got rejected at line 1: \
                 status is \"done\" in the trace, the model expects \"running\"\n"
            ),
            "{command}: {output}"
        );
    }
    Ok(())
}

#[test]
fn golden_traces_without_any_spec_fail_and_the_others_are_still_checked() -> Result<()> {
    let product = product_with_traces("Refund", TRACE_LINE)?;
    for command in ["trace", "verify"] {
        let (code, output) = product.baukit(&["models", command], &[])?;
        assert_eq!(code, FINDINGS_EXIT, "{command}: {output}");
        for expected in [
            "FAIL  Refund/traces: no RefundTrace.tla in ",
            "models/Refund, and baukit ships none",
        ] {
            assert!(output.contains(expected), "{command}: {output}");
        }
    }
    let payment = product.model("Payment", &["PaymentTrace.tla", "PaymentTrace.cfg"])?;
    fs::create_dir_all(payment.join("traces"))?;
    fs::write(
        payment.join("traces/charge.ndjson"),
        format!("{TRACE_LINE}\n"),
    )?;
    let (code, output) = product.baukit(&["models", "trace"], &product.with_jar("accepted")?)?;
    assert_eq!(code, FINDINGS_EXIT, "{output}");
    assert!(output.contains("FAIL  Refund/traces"), "{output}");
    assert!(
        output.contains("ok    Payment/traces/charge.ndjson (accepted)"),
        "{output}"
    );
    Ok(())
}
