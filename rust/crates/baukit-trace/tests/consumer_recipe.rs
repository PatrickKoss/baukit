//! Builds `consumer-recipe` with its feature off and on. Off, `baukit-trace`
//! must not appear among its normal dependencies; on, its test must find the
//! trace line the lease wrote.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const CONSUMER: &str = "baukit-trace-consumer-recipe";

fn workspace_manifest() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml")
}

fn cargo(args: &[&str]) -> std::io::Result<Output> {
    Command::new(env!("CARGO"))
        .args(args)
        .arg("--manifest-path")
        .arg(workspace_manifest())
        .env(
            "CARGO_TARGET_DIR",
            Path::new(env!("CARGO_TARGET_TMPDIR")).join("consumer-recipe"),
        )
        .output()
}

fn normal_dependencies(features: &[&str]) -> std::io::Result<String> {
    let mut args = vec![
        "tree",
        "--offline",
        "--locked",
        "-p",
        CONSUMER,
        "-e",
        "normal",
        "--prefix",
        "none",
    ];
    args.extend_from_slice(features);
    let output = cargo(&args)?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn lists_baukit_trace(tree: &str) -> bool {
    tree.lines().any(|line| line.starts_with("baukit-trace v"))
}

#[test]
fn feature_off_leaves_baukit_trace_out_of_the_dependency_tree() {
    let tree = normal_dependencies(&[]).unwrap();
    assert!(tree.starts_with(CONSUMER), "{tree}");
    assert!(!lists_baukit_trace(&tree), "{tree}");
}

#[test]
fn feature_on_pulls_in_baukit_trace_with_its_feature() {
    let tree = normal_dependencies(&["--features", "trace-validation"]).unwrap();
    assert!(lists_baukit_trace(&tree), "{tree}");
    let enabled = normal_dependencies(&[
        "--features",
        "trace-validation",
        "-e",
        "features",
        "-i",
        "baukit-trace",
    ])
    .unwrap();
    assert!(
        enabled.contains("baukit-trace feature \"trace-validation\""),
        "{enabled}"
    );
}

#[test]
fn consumer_tests_pass_with_the_feature_off_and_on() {
    for features in [&[][..], &["--features", "trace-validation"][..]] {
        let mut args = vec![
            "test",
            "--offline",
            "--locked",
            "-p",
            CONSUMER,
            "--test",
            "recipe",
        ];
        args.extend_from_slice(features);
        let output = cargo(&args).unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "{features:?}\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            stdout.contains("test result: ok. 1 passed"),
            "{features:?}\n{stdout}"
        );
    }
}
