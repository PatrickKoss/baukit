use baukit_sync::hlc as production;
use baukit_verus::hlc as twin;

#[must_use]
pub fn same_error(production: production::HlcError, twin: twin::HlcError) -> bool {
    matches!(
        (production, twin),
        (
            production::HlcError::InvalidComponent,
            twin::HlcError::InvalidComponent
        ) | (
            production::HlcError::InvalidTimestamp,
            twin::HlcError::InvalidTimestamp
        ) | (
            production::HlcError::ExceedsSafeInteger,
            twin::HlcError::ExceedsSafeInteger
        ) | (
            production::HlcError::InvalidPhysicalClock,
            twin::HlcError::InvalidPhysicalClock
        ) | (
            production::HlcError::RemoteTooFarAhead,
            twin::HlcError::RemoteTooFarAhead
        ) | (
            production::HlcError::InvalidMaxDrift,
            twin::HlcError::InvalidMaxDrift
        )
    )
}

#[must_use]
pub fn same<T: PartialEq>(
    production: Result<T, production::HlcError>,
    twin: Result<T, twin::HlcError>,
) -> bool {
    match (production, twin) {
        (Ok(left), Ok(right)) => left == right,
        (Err(left), Err(right)) => same_error(left, right),
        _ => false,
    }
}

#[must_use]
pub fn now_matches(state: (i64, i64), physical: i64) -> bool {
    same(
        production::now_step(state, physical),
        twin::now_step(state, physical),
    )
}

#[must_use]
pub fn observe_matches(state: (i64, i64), physical: i64, remote: i64, max_drift_ms: i64) -> bool {
    same(
        production::observe_step(state, physical, remote, max_drift_ms),
        twin::observe_step(state, physical, remote, max_drift_ms),
    )
}

fn decoded(timestamp: i64) -> Result<production::HlcStep, production::HlcError> {
    Ok(production::HlcTimestamp::from_stored(timestamp)?.parts())
}

#[must_use]
pub fn codec_matches(wall: i64, counter: i64, timestamp: i64) -> bool {
    same(
        production::encode(wall, counter),
        twin::encode(wall, counter),
    ) && same(decoded(timestamp), twin::decode(timestamp))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const MAX: i64 = production::MAX_ENCODED_TIMESTAMP;
    /// Wall times, physical times and drift bounds next to the limits of the kernels.
    const EDGE_TIMES: [i64; 12] = [
        i64::MIN,
        -1,
        0,
        1,
        2,
        MAX / 1_000 - 1,
        MAX / 1_000,
        MAX / 1_000 + 1,
        MAX - 1,
        MAX,
        MAX + 1,
        i64::MAX,
    ];
    const EDGE_COUNTERS: [i64; 8] = [i64::MIN, -1, 0, 1, 998, 999, 1_000, i64::MAX];

    /// Every edge state with every edge physical time.
    fn edge_steps() -> impl Iterator<Item = ((i64, i64), i64)> {
        EDGE_TIMES.into_iter().flat_map(|wall| {
            EDGE_COUNTERS.into_iter().flat_map(move |count| {
                EDGE_TIMES
                    .into_iter()
                    .map(move |physical| ((wall, count), physical))
            })
        })
    }

    /// The edge times themselves and every timestamp that encodes an edge state.
    fn edge_remotes() -> Vec<i64> {
        let encoded = EDGE_TIMES.into_iter().flat_map(|wall| {
            EDGE_COUNTERS
                .into_iter()
                .filter_map(move |count| production::encode(wall, count).ok())
        });
        EDGE_TIMES.into_iter().chain(encoded).collect()
    }

    fn component() -> impl Strategy<Value = i64> {
        prop_oneof![
            -2_i64..2_000,
            MAX / 1_000 - 2..MAX / 1_000 + 2,
            MAX - 2..=MAX + 2,
            any::<i64>(),
        ]
    }

    fn counter() -> impl Strategy<Value = i64> {
        prop_oneof![-1_i64..=1_000, any::<i64>()]
    }

    /// A wall clock and a physical clock, at most 1 ms apart in half the cases.
    fn clocks() -> impl Strategy<Value = (i64, i64)> {
        component().prop_flat_map(|wall| {
            let near = wall.saturating_sub(1)..=wall.saturating_add(1);
            (Just(wall), prop_oneof![component(), near])
        })
    }

    /// Wall clock, physical clock and remote timestamp. A third of the cases come
    /// from `same_millisecond`; in half of the rest the remote is at most 2 ms
    /// from the wall clock.
    fn observed() -> impl Strategy<Value = (i64, i64, i64)> {
        let nearby = clocks().prop_flat_map(|(wall, physical)| {
            let near = (-2_i64..=2, 0_i64..1_000).prop_map(move |(offset, count)| {
                let remote_wall = wall.saturating_add(offset);
                production::encode(remote_wall, count).unwrap_or(remote_wall)
            });
            (Just(wall), Just(physical), prop_oneof![component(), near])
        });
        prop_oneof![2 => nearby, 1 => same_millisecond()]
    }

    /// The wall clock and the remote share a millisecond the physical clock has
    /// not passed, so only the two counters decide the next counter.
    fn same_millisecond() -> impl Strategy<Value = (i64, i64, i64)> {
        (1_i64..2_000, 0_i64..=1, 0_i64..1_000).prop_map(|(wall, lag, count)| {
            (
                wall,
                wall - lag,
                production::encode(wall, count).unwrap_or(wall),
            )
        })
    }

    fn drift() -> impl Strategy<Value = i64> {
        prop_oneof![-1_i64..=2, component()]
    }

    /// V-01: twin and production `now_step` agree on every combination of edge values and on
    /// sampled inputs.
    /// Guards: baukit_sync::hlc::now_step
    /// Mutant: crates/baukit-sync/src/hlc.rs: `physical > state.0` -> `physical >= state.0`
    #[test]
    fn now_step_matches() {
        for (state, physical) in edge_steps() {
            assert!(now_matches(state, physical), "{state:?} {physical}");
        }
        proptest!(|((wall, physical) in clocks(), count in counter())| {
            prop_assert!(now_matches((wall, count), physical));
        });
    }

    /// V-01: twin and production `observe_step` agree on every combination of edge values and
    /// on sampled inputs.
    /// Guards: baukit_sync::hlc::observe_step
    /// Mutant: crates/baukit-sync/src/hlc.rs: `check_drift(remote_wall, physical, max_drift_ms)` -> `check_drift(physical, physical, max_drift_ms)`
    #[test]
    fn observe_step_matches() {
        let remotes = edge_remotes();
        for (state, physical) in edge_steps() {
            for &remote in &remotes {
                for drift in EDGE_TIMES {
                    assert!(
                        observe_matches(state, physical, remote, drift),
                        "{state:?} {physical} {remote} {drift}"
                    );
                }
            }
        }
        proptest!(|(
            (wall, physical, remote) in observed(),
            count in counter(),
            drift in drift(),
        )| {
            prop_assert!(observe_matches((wall, count), physical, remote, drift));
        });
    }

    proptest! {
        /// V-01: twin and production encode and decode alike on sampled inputs.
        /// Guards: baukit_sync::hlc::encode
        /// Guards: baukit_sync::hlc::timestamp::HlcTimestamp::from_stored
        /// Guards: baukit_sync::hlc::timestamp::HlcTimestamp::parts
        /// Mutant: crates/baukit-sync/src/hlc/timestamp.rs: `self.0 - 1` -> `self.0`
        #[test]
        fn codec_matches_production(wall in component(), count in counter(), timestamp in component()) {
            prop_assert!(codec_matches(wall, count, timestamp));
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// V-01: twin and production `now_step` agree on every input.
    /// Bounds: none, straight-line code over unconstrained `i64`.
    /// Guards: baukit_sync::hlc::now_step
    /// Mutant: crates/baukit-sync/src/hlc.rs: `physical > state.0` -> `physical >= state.0`
    #[kani::proof]
    fn now_step_equivalent() {
        let (state, physical) = ((kani::any(), kani::any()), kani::any());
        assert!(now_matches(state, physical));
        kani::cover!(production::now_step(state, physical).is_ok());
    }

    /// V-01: twin and production `observe_step` agree on every input.
    /// Bounds: none, straight-line code over unconstrained `i64`.
    /// Guards: baukit_sync::hlc::observe_step
    /// Mutant: crates/baukit-sync/src/hlc.rs: `state.1.max(remote_counter) + 1` -> `state.1 + 1`
    #[kani::proof]
    #[kani::solver(kissat)]
    fn observe_step_equivalent() {
        let (state, physical) = ((kani::any(), kani::any()), kani::any());
        let (remote, max_drift) = (kani::any(), kani::any());
        assert!(observe_matches(state, physical, remote, max_drift));
        kani::cover!(production::observe_step(state, physical, remote, max_drift).is_ok());
    }

    /// V-01: twin and production encode and decode alike on every input.
    /// Bounds: none, straight-line code over unconstrained `i64`.
    /// Guards: baukit_sync::hlc::encode
    /// Guards: baukit_sync::hlc::timestamp::HlcTimestamp::from_stored
    /// Guards: baukit_sync::hlc::timestamp::HlcTimestamp::parts
    /// Mutant: crates/baukit-sync/src/hlc.rs: `encoded > MAX_ENCODED_TIMESTAMP` -> `encoded >= MAX_ENCODED_TIMESTAMP`
    #[kani::proof]
    #[kani::solver(kissat)]
    fn codec_equivalent() {
        let (wall, counter, timestamp) = (kani::any(), kani::any(), kani::any());
        assert!(codec_matches(wall, counter, timestamp));
        kani::cover!(production::encode(wall, counter).is_ok());
        kani::cover!(decoded(timestamp).is_ok());
    }
}
