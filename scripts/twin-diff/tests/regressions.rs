//! The Rust side of every shared vector and regression fixture, and the reach of the generators.

use std::collections::BTreeSet;

use baukit_test::DifferentialRng;
use baukit_twin_diff::{
    Twin, erasure::ErasureReceipt, hlc::Hlc, pull::PullWindow, read_json, regression_files,
    repository_root,
};
use serde_json::Value;

const COVERAGE_CASES: usize = 2_000;
const COVERAGE_SEED: u64 = 7;

fn assert_rust_matches<T: Twin>(vectors: &str) -> Result<(), String> {
    let root = repository_root();
    let mut files = regression_files::<T>(&root).map_err(|error| error.to_string())?;
    files.push(root.join(vectors));
    for path in files {
        let document = read_json(&path).map_err(|error| error.to_string())?;
        let cases = T::cases(&document).map_err(|error| format!("{}: {error}", path.display()))?;
        assert!(
            !cases.is_empty(),
            "{} holds no {} cases",
            path.display(),
            T::NAME
        );
        for (case, recorded) in cases {
            assert_eq!(T::expected(&case), recorded, "{}: {case:?}", path.display());
        }
    }
    Ok(())
}

#[test]
fn hlc_vectors_and_regressions_hold_in_rust() -> Result<(), String> {
    assert_rust_matches::<Hlc>("fixtures/sync/hlc-generated-v1.json")
}

#[test]
fn pull_window_vectors_and_regressions_hold_in_rust() -> Result<(), String> {
    assert_rust_matches::<PullWindow>("fixtures/sync/pull-pass-v1.json")
}

#[test]
fn erasure_vectors_and_regressions_hold_in_rust() -> Result<(), String> {
    assert_rust_matches::<ErasureReceipt>("fixtures/erasure/receipts-v1.json")
}

#[test]
fn a_document_round_trips_its_case() {
    let mut rng = DifferentialRng::new(COVERAGE_SEED);
    for _ in 0..50 {
        let trace = Hlc::generate(&mut rng);
        let cases = Hlc::cases(&Hlc::document(&trace, "case")).expect("hlc document");
        assert_eq!(cases, vec![(trace.clone(), Hlc::expected(&trace))]);
        let window = PullWindow::generate(&mut rng);
        let cases =
            PullWindow::cases(&PullWindow::document(&window, "case")).expect("pull document");
        assert_eq!(cases, vec![(window, PullWindow::expected(&window))]);
        let outcome = ErasureReceipt::generate(&mut rng);
        let cases = ErasureReceipt::cases(&ErasureReceipt::document(&outcome, "case"))
            .expect("erasure document");
        assert_eq!(
            cases,
            vec![(outcome.clone(), ErasureReceipt::expected(&outcome))]
        );
    }
}

fn outcome_kinds<T: Twin>(kind: impl Fn(&Value) -> Vec<String>) -> BTreeSet<String> {
    let mut rng = DifferentialRng::new(COVERAGE_SEED);
    (0..COVERAGE_CASES)
        .flat_map(|_| kind(&T::expected(&T::generate(&mut rng))))
        .collect()
}

fn set(kinds: &[&str]) -> BTreeSet<String> {
    kinds.iter().map(|kind| (*kind).to_owned()).collect()
}

#[test]
fn generators_reach_every_outcome() {
    let hlc = outcome_kinds::<Hlc>(|steps| {
        steps
            .as_array()
            .into_iter()
            .flatten()
            .map(|step| {
                step.get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("ok")
                    .to_owned()
            })
            .collect()
    });
    assert_eq!(
        hlc,
        set(&[
            "exceeds_safe_integer",
            "invalid_component",
            "invalid_max_drift",
            "invalid_physical_clock",
            "invalid_timestamp",
            "ok",
            "remote_too_far_ahead",
        ])
    );
    let pull = outcome_kinds::<PullWindow>(|output| {
        vec![match output {
            Value::String(verdict) => verdict.clone(),
            Value::Null => "page-ends".to_owned(),
            _ => "page-continues".to_owned(),
        }]
    });
    assert_eq!(
        pull,
        set(&[
            "accept",
            "negative",
            "page-continues",
            "page-ends",
            "resync_required"
        ])
    );
    let erasure = outcome_kinds::<ErasureReceipt>(|output| {
        let status = output
            .pointer("/receipt/status")
            .and_then(Value::as_str)
            .unwrap_or("none");
        vec![format!(
            "{}:{status}",
            output["clientOutcome"].as_str().unwrap_or("")
        )]
    });
    assert_eq!(
        erasure,
        set(&["failed:none", "receipt:completed", "receipt:pending"])
    );
}
