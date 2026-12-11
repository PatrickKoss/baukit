//! `baukit_sync::hlc` against `@baukit/sync-client` `nowStep` and `observeStep`.
//!
//! Fixtures use the trace format of `fixtures/sync/hlc-generated-v1.json`.

use baukit_sync::hlc::{
    COUNTERS_PER_MILLISECOND, DEFAULT_MAX_DRIFT_MS, HlcError, HlcStep, MAX_ENCODED_TIMESTAMP,
    encode, now_step, observe_step,
};
use baukit_test::DifferentialRng;
use serde_json::{Value, json};

use crate::{Twin, array, between, integer, pick, string};

const BASE_MS: i64 = 1_767_225_600_000;
const MAX_WALL_MS: i64 = MAX_ENCODED_TIMESTAMP / COUNTERS_PER_MILLISECOND;
const MAX_STEPS: u64 = 12;
const EDGE_PHYSICAL: [i64; 6] = [
    -1,
    0,
    1,
    MAX_WALL_MS,
    MAX_WALL_MS + 1,
    MAX_ENCODED_TIMESTAMP,
];
const EDGE_REMOTE: [i64; 5] = [-1, 0, 1, MAX_ENCODED_TIMESTAMP, MAX_ENCODED_TIMESTAMP + 1];

/// A local or remote clock event.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation {
    /// `now_step` at this physical time.
    Now {
        /// Physical time in milliseconds.
        physical: i64,
    },
    /// `observe_step` of a remote timestamp at this physical time.
    Observe {
        /// Physical time in milliseconds.
        physical: i64,
        /// Encoded remote timestamp.
        remote: i64,
    },
}

/// A clock trace from one start state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Trace {
    /// Drift bound for every observe step.
    pub max_drift_ms: i64,
    /// Wall time and counter before the first step.
    pub start: HlcStep,
    /// The events in order.
    pub steps: Vec<Operation>,
}

/// The HLC twin.
pub struct Hlc;

const fn code(error: HlcError) -> &'static str {
    match error {
        HlcError::InvalidComponent => "invalid_component",
        HlcError::InvalidTimestamp => "invalid_timestamp",
        HlcError::ExceedsSafeInteger => "exceeds_safe_integer",
        HlcError::InvalidPhysicalClock => "invalid_physical_clock",
        HlcError::EmptyDeviceId => "empty_device_id",
        HlcError::RemoteTooFarAhead => "remote_too_far_ahead",
        HlcError::InvalidMaxDrift => "invalid_max_drift",
        _ => "unknown",
    }
}

fn outcomes(trace: &Trace) -> Vec<Value> {
    let mut state = trace.start;
    trace
        .steps
        .iter()
        .map(|operation| {
            let next = match *operation {
                Operation::Now { physical } => now_step(state, physical),
                Operation::Observe { physical, remote } => {
                    observe_step(state, physical, remote, trace.max_drift_ms)
                }
            };
            match next.and_then(|next| Ok((next, encode(next.0, next.1)?))) {
                Ok((next, timestamp)) => {
                    state = next;
                    json!({ "state": [next.0, next.1], "timestamp": timestamp })
                }
                Err(error) => json!({ "error": code(error) }),
            }
        })
        .collect()
}

fn generate_start(rng: &mut DifferentialRng) -> HlcStep {
    match rng.below(10) {
        0 => (
            MAX_WALL_MS,
            MAX_ENCODED_TIMESTAMP % COUNTERS_PER_MILLISECOND - between(rng, 1, 3),
        ),
        1 => (
            pick(rng, &[-1, 0, BASE_MS]),
            pick(rng, &[-1, 0, COUNTERS_PER_MILLISECOND]),
        ),
        _ => (
            BASE_MS + between(rng, -5, 5),
            between(rng, 0, COUNTERS_PER_MILLISECOND - 1),
        ),
    }
}

fn generate_remote(rng: &mut DifferentialRng, physical: i64, max_drift_ms: i64) -> i64 {
    let wall = match rng.below(8) {
        0 => return pick(rng, &EDGE_REMOTE),
        1 => physical.saturating_add(max_drift_ms) + between(rng, -1, 1),
        _ => physical + between(rng, -20, 20),
    };
    wall.saturating_mul(COUNTERS_PER_MILLISECOND) + between(rng, 1, COUNTERS_PER_MILLISECOND)
}

impl Twin for Hlc {
    type Case = Trace;

    const NAME: &'static str = "hlc";
    const REGRESSIONS: &'static str = "fixtures/sync/regressions";

    fn generate(rng: &mut DifferentialRng) -> Trace {
        let max_drift_ms = match rng.below(10) {
            0 => pick(rng, &[-1, 0]),
            1 => between(rng, 1, 1_000),
            _ => DEFAULT_MAX_DRIFT_MS,
        };
        let start = generate_start(rng);
        let mut physical = start.0.max(0) + between(rng, -3, 3);
        let length = rng.below(MAX_STEPS) + 1;
        let steps = (0..length)
            .map(|_| {
                physical = if rng.chance(1, 12) {
                    pick(rng, &EDGE_PHYSICAL)
                } else {
                    physical.clamp(0, MAX_WALL_MS) + between(rng, -3, 3)
                };
                if rng.chance(1, 2) {
                    Operation::Now { physical }
                } else {
                    let remote = generate_remote(rng, physical, max_drift_ms);
                    Operation::Observe { physical, remote }
                }
            })
            .collect();
        Trace {
            max_drift_ms,
            start,
            steps,
        }
    }

    fn input(trace: &Trace) -> Value {
        json!({
            "maxDriftMs": trace.max_drift_ms,
            "start": [trace.start.0, trace.start.1],
            "steps": trace.steps.iter().map(step_input).collect::<Vec<_>>(),
        })
    }

    fn expected(trace: &Trace) -> Value {
        Value::Array(outcomes(trace))
    }

    fn shrink(trace: &Trace) -> Vec<Trace> {
        let mut candidates = Vec::new();
        if trace.steps.len() > 1 {
            for index in 0..trace.steps.len() {
                let mut steps = trace.steps.clone();
                steps.remove(index);
                candidates.push(Trace {
                    steps,
                    ..trace.clone()
                });
            }
        }
        if trace.max_drift_ms != DEFAULT_MAX_DRIFT_MS {
            candidates.push(Trace {
                max_drift_ms: DEFAULT_MAX_DRIFT_MS,
                ..trace.clone()
            });
        }
        candidates
    }

    fn document(trace: &Trace, name: &str) -> Value {
        let steps: Vec<Value> = trace
            .steps
            .iter()
            .zip(outcomes(trace))
            .map(|(operation, expect)| {
                let mut step = step_input(operation);
                if let Some(fields) = step.as_object_mut() {
                    fields.insert("expect".to_owned(), expect);
                }
                step
            })
            .collect();
        json!({
            "version": 1,
            "maxDriftMs": trace.max_drift_ms,
            "traces": [{ "name": name, "start": [trace.start.0, trace.start.1], "steps": steps }],
        })
    }

    fn cases(document: &Value) -> Result<Vec<(Trace, Value)>, String> {
        let max_drift_ms = integer(document, "maxDriftMs")?;
        array(document, "traces")?
            .iter()
            .map(|trace| {
                let start = match array(trace, "start")? {
                    [wall, counter] => (
                        wall.as_i64().ok_or("start wall time must be an integer")?,
                        counter.as_i64().ok_or("start counter must be an integer")?,
                    ),
                    _ => return Err("start must hold a wall time and a counter".to_owned()),
                };
                let mut steps = Vec::new();
                let mut expected = Vec::new();
                for step in array(trace, "steps")? {
                    steps.push(parse_step(step)?);
                    expected.push(step.get("expect").cloned().ok_or("step needs expect")?);
                }
                let case = Trace {
                    max_drift_ms,
                    start,
                    steps,
                };
                Ok((case, Value::Array(expected)))
            })
            .collect()
    }
}

fn step_input(operation: &Operation) -> Value {
    match *operation {
        Operation::Now { physical } => json!({ "op": "now", "physical": physical, "remote": null }),
        Operation::Observe { physical, remote } => {
            json!({ "op": "observe", "physical": physical, "remote": remote })
        }
    }
}

fn parse_step(step: &Value) -> Result<Operation, String> {
    let physical = integer(step, "physical")?;
    match string(step, "op")? {
        "now" => Ok(Operation::Now { physical }),
        "observe" => Ok(Operation::Observe {
            physical,
            remote: integer(step, "remote")?,
        }),
        other => Err(format!("unknown op {other}")),
    }
}
