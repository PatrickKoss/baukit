#![cfg(test)]
use std::process::Command;

#[test]
fn the_dependency_graph_compiles_a_single_rustls_crypto_provider() {
    let output = Command::new(env!("CARGO"))
        .args(["tree", "--locked", "--offline", "--workspace"])
        .args(["--all-features", "--invert", "rustls", "--depth", "0"])
        .args(["--prefix", "none", "--format", "{f}"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("cargo tree should start");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let features = String::from_utf8(output.stdout).expect("cargo tree prints UTF-8");
    let providers: Vec<&str> = features
        .trim()
        .split(',')
        .filter(|feature| matches!(*feature, "aws_lc_rs" | "ring"))
        .collect();
    assert_eq!(providers, ["aws_lc_rs"], "rustls features: {features}");
}
