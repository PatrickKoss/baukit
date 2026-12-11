//! `baukit_erasure::ErasureOutcome` receipts against the `@baukit/api-runtime/erasure` client.
//!
//! The Rust side serializes a receipt with its status code; the TypeScript client reads it from
//! the erase response. Fixtures use the format of `fixtures/erasure/receipts-v1.json`.

use baukit_erasure::{ErasureOutcome, ErasureState};
use baukit_test::DifferentialRng;
use jiff::Timestamp;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{Twin, array, between, string};

const LAST_SECOND: i64 = 7_258_118_399;
const MAX_NANOSECOND: i64 = 999_999_999;

/// The erasure receipt twin.
pub struct ErasureReceipt;

fn http_status(outcome: &ErasureOutcome) -> u16 {
    outcome.status_code().as_u16()
}

fn receipt(outcome: &ErasureOutcome) -> Value {
    serde_json::to_value(outcome).unwrap_or(Value::Null)
}

fn client_outcome(outcome: &ErasureOutcome) -> &'static str {
    match outcome.status {
        ErasureState::Failed => "failed",
        ErasureState::Pending | ErasureState::Completed => "receipt",
    }
}

fn completion(rng: &mut DifferentialRng) -> Option<Timestamp> {
    let nanoseconds = if rng.chance(1, 3) {
        0
    } else {
        between(rng, 0, MAX_NANOSECOND)
    };
    let seconds = between(rng, 0, LAST_SECOND);
    Timestamp::new(seconds, i32::try_from(nanoseconds).unwrap_or(0)).ok()
}

impl Twin for ErasureReceipt {
    type Case = ErasureOutcome;

    const NAME: &'static str = "erasure";
    const REGRESSIONS: &'static str = "fixtures/erasure/regressions";

    fn generate(rng: &mut DifferentialRng) -> ErasureOutcome {
        let operation_id = Uuid::from_u64_pair(rng.next_u64(), rng.next_u64());
        let status = match rng.below(3) {
            0 => ErasureState::Pending,
            1 => ErasureState::Completed,
            _ => ErasureState::Failed,
        };
        let completed_at = match status {
            ErasureState::Completed => completion(rng),
            ErasureState::Pending | ErasureState::Failed => None,
        };
        ErasureOutcome {
            status,
            operation_id,
            completed_at,
        }
    }

    fn input(outcome: &ErasureOutcome) -> Value {
        json!({ "httpStatus": http_status(outcome), "receipt": receipt(outcome) })
    }

    fn expected(outcome: &ErasureOutcome) -> Value {
        match client_outcome(outcome) {
            "failed" => json!({ "clientOutcome": "failed" }),
            other => json!({ "clientOutcome": other, "receipt": receipt(outcome) }),
        }
    }

    fn shrink(outcome: &ErasureOutcome) -> Vec<ErasureOutcome> {
        let mut candidates = Vec::new();
        if !outcome.operation_id.is_nil() {
            candidates.push(ErasureOutcome {
                operation_id: Uuid::nil(),
                ..outcome.clone()
            });
        }
        if let Some(at) = outcome.completed_at {
            for smaller in [
                Timestamp::new(at.as_second(), 0),
                Timestamp::new(0, at.subsec_nanosecond()),
            ] {
                if let Ok(smaller) = smaller
                    && smaller != at
                {
                    candidates.push(ErasureOutcome {
                        completed_at: Some(smaller),
                        ..outcome.clone()
                    });
                }
            }
        }
        candidates
    }

    fn document(outcome: &ErasureOutcome, name: &str) -> Value {
        json!({
            "schemaVersion": 1,
            "cases": [{
                "name": name,
                "httpStatus": http_status(outcome),
                "receipt": receipt(outcome),
                "clientOutcome": client_outcome(outcome),
            }],
        })
    }

    fn cases(document: &Value) -> Result<Vec<(ErasureOutcome, Value)>, String> {
        array(document, "cases")?
            .iter()
            .map(|vector| {
                let recorded = vector
                    .get("receipt")
                    .cloned()
                    .ok_or("case needs a receipt")?;
                let outcome: ErasureOutcome = serde_json::from_value(recorded.clone())
                    .map_err(|error| format!("invalid receipt: {error}"))?;
                let status = vector.get("httpStatus").and_then(Value::as_u64);
                if status != Some(u64::from(http_status(&outcome))) {
                    return Err(format!("httpStatus {status:?} does not match {recorded}"));
                }
                let output = match string(vector, "clientOutcome")? {
                    "failed" => json!({ "clientOutcome": "failed" }),
                    other => json!({ "clientOutcome": other, "receipt": recorded }),
                };
                Ok((outcome, output))
            })
            .collect()
    }
}
