//! Hybrid logical timestamps compatible with JavaScript safe integers.
//!
//! An encoded timestamp is `wall_time_ms * 1_000 + counter + 1`. The added one
//! reserves zero as invalid. [`HybridLogicalClock`] combines an injected
//! physical clock with a logical counter, so local timestamps keep increasing
//! when physical time stalls or moves backward.
//!
//! A push request holds a [`ClientTimestamp`]. Merging and storing take an
//! [`HlcTimestamp`], which a request only yields through
//! [`ClientTimestamp::accept`].

use baukit_trace::{always, sometimes};
use serde::{Deserialize, Serialize};
use thiserror::Error;

mod timestamp;

pub use timestamp::{ClientTimestamp, HlcTimestamp};

/// Number of logical counter values available in one physical millisecond.
pub const COUNTERS_PER_MILLISECOND: i64 = 1_000;

/// Largest encoded timestamp that every JavaScript runtime can represent exactly.
pub const MAX_ENCODED_TIMESTAMP: i64 = 9_007_199_254_740_991;

/// Default bound on how far a remote wall time may lead the local physical clock.
pub const DEFAULT_MAX_DRIFT_MS: i64 = 24 * 60 * 60 * 1_000;

/// Wall time and logical counter of a clock.
pub type HlcStep = (i64, i64);

/// Serializable state needed to restore a clock.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HybridLogicalClockState {
    /// Physical millisecond component retained by the clock.
    pub wall_time_ms: i64,
    /// Logical counter within `wall_time_ms`.
    pub counter: i64,
    /// Caller-supplied identifier used to reject state from another clock.
    pub device_id: String,
}

/// Invalid input or exhausted JavaScript-safe timestamp space.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[non_exhaustive]
pub enum HlcError {
    /// A wall-time or counter component is outside its accepted range.
    #[error("invalid hybrid logical timestamp component")]
    InvalidComponent,
    /// An encoded timestamp is not a positive JavaScript safe integer.
    #[error("invalid encoded hybrid logical timestamp")]
    InvalidTimestamp,
    /// Encoding or logical rollover would exceed the JavaScript safe-integer limit.
    #[error("hybrid logical timestamp exceeds safe integer range")]
    ExceedsSafeInteger,
    /// The injected physical clock returned a negative or unsafe value.
    #[error("physical clock must return a non-negative safe integer")]
    InvalidPhysicalClock,
    /// The caller supplied a blank clock identifier.
    #[error("HLC device id must not be empty")]
    EmptyDeviceId,
    /// A remote wall time leads the local physical clock by more than the drift bound.
    #[error("remote hybrid logical timestamp is too far ahead of the local clock")]
    RemoteTooFarAhead,
    /// The configured drift bound is negative.
    #[error("HLC max drift must not be negative")]
    InvalidMaxDrift,
}

impl HlcError {
    /// Stable code for the wire, equal to the `code` of
    /// `HybridLogicalClockError` in `@baukit/sync-client`.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidComponent => "invalid_component",
            Self::InvalidTimestamp => "invalid_timestamp",
            Self::ExceedsSafeInteger => "exceeds_safe_integer",
            Self::InvalidPhysicalClock => "invalid_physical_clock",
            Self::EmptyDeviceId => "empty_device_id",
            Self::RemoteTooFarAhead => "remote_too_far_ahead",
            Self::InvalidMaxDrift => "invalid_max_drift",
        }
    }
}

/// Computes the state after a local event, without side effects.
///
/// # Errors
///
/// [`HlcError::InvalidPhysicalClock`] for a physical time outside
/// `0..=MAX_ENCODED_TIMESTAMP`, [`HlcError::InvalidComponent`] for an invalid
/// state, and [`HlcError::ExceedsSafeInteger`] when no later timestamp exists.
pub fn now_step(state: HlcStep, physical: i64) -> Result<HlcStep, HlcError> {
    check_physical(physical)?;
    encode(state.0, state.1)?;
    let wall = physical.max(state.0);
    let counter = if physical > state.0 { 0 } else { state.1 + 1 };
    roll_over(wall, counter)
}

/// Computes the state after receiving `remote`, without side effects.
///
/// # Errors
///
/// [`HlcError::InvalidTimestamp`] for an invalid remote,
/// [`HlcError::RemoteTooFarAhead`] when the remote wall time exceeds
/// `physical + max_drift_ms`, [`HlcError::InvalidMaxDrift`] for a negative
/// bound, and the errors of [`now_step`].
pub fn observe_step(
    state: HlcStep,
    physical: i64,
    remote: i64,
    max_drift_ms: i64,
) -> Result<HlcStep, HlcError> {
    let (remote_wall, remote_counter) = HlcTimestamp::from_stored(remote)?.parts();
    check_physical(physical)?;
    encode(state.0, state.1)?;
    check_drift(remote_wall, physical, max_drift_ms)?;
    let wall = physical.max(state.0).max(remote_wall);
    let counter = if wall == state.0 && wall == remote_wall {
        state.1.max(remote_counter) + 1
    } else if wall == state.0 {
        state.1 + 1
    } else if wall == remote_wall {
        remote_counter + 1
    } else {
        0
    };
    roll_over(wall, counter)
}

fn check_physical(physical: i64) -> Result<(), HlcError> {
    if (0..=MAX_ENCODED_TIMESTAMP).contains(&physical) {
        Ok(())
    } else {
        Err(HlcError::InvalidPhysicalClock)
    }
}

fn check_drift(remote_wall: i64, physical: i64, max_drift_ms: i64) -> Result<(), HlcError> {
    if max_drift_ms < 0 {
        return Err(HlcError::InvalidMaxDrift);
    }
    if remote_wall > physical.saturating_add(max_drift_ms) {
        return Err(HlcError::RemoteTooFarAhead);
    }
    Ok(())
}

fn roll_over(wall: i64, counter: i64) -> Result<HlcStep, HlcError> {
    let step = if counter >= COUNTERS_PER_MILLISECOND {
        (wall.checked_add(1).ok_or(HlcError::ExceedsSafeInteger)?, 0)
    } else {
        (wall, counter)
    };
    encode(step.0, step.1)?;
    Ok(step)
}

/// Encodes physical milliseconds and a logical counter into one timestamp.
///
/// # Errors
///
/// Returns [`HlcError::InvalidComponent`] for a negative wall time or a counter
/// outside `0..1000`. Returns [`HlcError::ExceedsSafeInteger`] when the result
/// is above [`MAX_ENCODED_TIMESTAMP`].
pub fn encode(wall_time_ms: i64, counter: i64) -> Result<i64, HlcError> {
    if wall_time_ms < 0 || !(0..COUNTERS_PER_MILLISECOND).contains(&counter) {
        return Err(HlcError::InvalidComponent);
    }

    let encoded = wall_time_ms
        .checked_mul(COUNTERS_PER_MILLISECOND)
        .and_then(|value| value.checked_add(counter))
        .and_then(|value| value.checked_add(1))
        .ok_or(HlcError::ExceedsSafeInteger)?;
    if encoded > MAX_ENCODED_TIMESTAMP {
        return Err(HlcError::ExceedsSafeInteger);
    }
    Ok(encoded)
}

/// Stateful hybrid logical clock backed by a caller-supplied physical clock.
pub struct HybridLogicalClock<C> {
    device_id: String,
    physical_clock: C,
    state: HybridLogicalClockState,
    max_drift_ms: i64,
}

impl<C> HybridLogicalClock<C>
where
    C: FnMut() -> i64,
{
    /// Opens a clock from optional persisted state.
    ///
    /// Without persisted state the clock starts at wall time zero. State with
    /// invalid components, an unencodable value, or a different `device_id`
    /// is corrupt; the clock then starts at the current physical time instead
    /// of zero, so it does not reissue timestamps below those it handed out
    /// before. The caller owns loading and saving the snapshot. The drift
    /// bound defaults to [`DEFAULT_MAX_DRIFT_MS`].
    ///
    /// # Errors
    ///
    /// Returns [`HlcError::EmptyDeviceId`] when `device_id` is blank and
    /// [`HlcError::InvalidPhysicalClock`] when corrupt state meets an invalid
    /// physical reading.
    pub fn open(
        device_id: impl Into<String>,
        mut physical_clock: C,
        persisted: Option<HybridLogicalClockState>,
    ) -> Result<Self, HlcError> {
        let device_id = device_id.into();
        if device_id.trim().is_empty() {
            return Err(HlcError::EmptyDeviceId);
        }

        let wall_time_ms = match persisted {
            Some(state)
                if state.device_id == device_id
                    && encode(state.wall_time_ms, state.counter).is_ok() =>
            {
                return Ok(Self::with_state(device_id, physical_clock, state));
            }
            Some(_) => {
                let physical = physical_clock();
                check_physical(physical)?;
                physical
            }
            None => 0,
        };
        let state = HybridLogicalClockState {
            wall_time_ms,
            counter: 0,
            device_id: device_id.clone(),
        };
        Ok(Self::with_state(device_id, physical_clock, state))
    }

    /// Sets how far a remote wall time may lead the physical clock in [`Self::observe`].
    ///
    /// # Errors
    ///
    /// Returns [`HlcError::InvalidMaxDrift`] for a negative bound.
    pub fn with_max_drift_ms(mut self, max_drift_ms: i64) -> Result<Self, HlcError> {
        if max_drift_ms < 0 {
            return Err(HlcError::InvalidMaxDrift);
        }
        self.max_drift_ms = max_drift_ms;
        Ok(self)
    }

    const fn with_state(
        device_id: String,
        physical_clock: C,
        state: HybridLogicalClockState,
    ) -> Self {
        Self {
            device_id,
            physical_clock,
            state,
            max_drift_ms: DEFAULT_MAX_DRIFT_MS,
        }
    }

    /// Returns the next local timestamp and advances the clock.
    ///
    /// # Errors
    ///
    /// Returns [`HlcError::InvalidPhysicalClock`] for an invalid clock reading.
    /// Returns [`HlcError::ExceedsSafeInteger`] when no later safe timestamp is
    /// available. State remains unchanged on error.
    pub fn now(&mut self) -> Result<HlcTimestamp, HlcError> {
        let physical = (self.physical_clock)();
        let step = now_step(self.step(), physical)?;
        self.commit(step)
    }

    /// Observes a remote timestamp and returns a timestamp ordered after it.
    ///
    /// # Errors
    ///
    /// Returns [`HlcError::InvalidTimestamp`] for invalid remote input,
    /// [`HlcError::RemoteTooFarAhead`] when the remote leads the physical clock
    /// by more than the drift bound, [`HlcError::InvalidPhysicalClock`] for an
    /// invalid local clock reading, or [`HlcError::ExceedsSafeInteger`] when
    /// no later timestamp is available. State remains unchanged on error.
    pub fn observe(&mut self, remote_timestamp: i64) -> Result<HlcTimestamp, HlcError> {
        let physical = (self.physical_clock)();
        let step = observe_step(self.step(), physical, remote_timestamp, self.max_drift_ms)?;
        self.commit(step)
    }

    /// Returns an owned snapshot suitable for caller-controlled persistence.
    #[must_use]
    pub fn snapshot(&self) -> HybridLogicalClockState {
        self.state.clone()
    }

    const fn step(&self) -> HlcStep {
        (self.state.wall_time_ms, self.state.counter)
    }

    fn commit(&mut self, (wall_time_ms, counter): HlcStep) -> Result<HlcTimestamp, HlcError> {
        let timestamp = HlcTimestamp::from_stored(encode(wall_time_ms, counter)?)?;
        let previous = self.step();
        always!((wall_time_ms, counter) > previous, "sync.hlc.never_back", {
            previous_wall_ms: previous.0,
            wall_ms: wall_time_ms
        });
        sometimes!(wall_time_ms == previous.0, "sync.hlc.logical_tick");
        self.state = HybridLogicalClockState {
            wall_time_ms,
            counter,
            device_id: self.device_id.clone(),
        };
        Ok(timestamp)
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    const SPAN: u8 = 4;

    const fn max_wall() -> i64 {
        MAX_ENCODED_TIMESTAMP / COUNTERS_PER_MILLISECOND
    }

    /// A value within `SPAN` of either `low` or `high`, keeping the solver on
    /// the boundaries instead of the full `i64` range.
    fn near(low: i64, high: i64) -> i64 {
        let offset = i64::from(kani::any::<u8>() % SPAN);
        if kani::any() {
            low + offset
        } else {
            high - offset
        }
    }

    fn any_valid_step() -> HlcStep {
        let step: HlcStep = (near(0, max_wall()), near(0, COUNTERS_PER_MILLISECOND - 1));
        kani::assume(encode(step.0, step.1).is_ok());
        step
    }

    fn any_physical() -> i64 {
        near(0, max_wall())
    }

    fn encoded(step: HlcStep) -> i64 {
        encode(step.0, step.1).unwrap_or(0)
    }

    /// K-09 for `now_step`: Ok advances the state; the wall time is at most
    /// `max(physical, state.wall) + 1` (the +1 is counter rollover); Err never
    /// changes a value (the function is pure) and nothing panics.
    /// Bounds: components within 4 of zero or their maximum, no loops.
    /// Guards: baukit_sync::hlc::now_step
    /// Mutant: crates/baukit-sync/src/hlc.rs: `physical > state.0` -> `physical >= state.0`
    #[kani::proof]
    fn now_step_advances_within_bound() {
        let state = any_valid_step();
        let physical = any_physical();
        if let Ok(next) = now_step(state, physical) {
            kani::cover!();
            assert!(encoded(next) > encoded(state));
            assert!(next.0 <= physical.max(state.0) + 1);
        }
    }

    /// K-09 for `observe_step`: Ok is above both the state and the remote,
    /// with wall time at most `max(physical + max_drift, state.wall) + 1`
    /// (the +1 is counter rollover). A remote beyond the drift bound is
    /// rejected. No panic. Bounds: components within 4 of zero or their
    /// maximum, drift below 4, no loops.
    /// Guards: baukit_sync::hlc::observe_step
    /// Mutant: crates/baukit-sync/src/hlc.rs: `check_drift(remote_wall, physical, max_drift_ms)` -> `check_drift(physical, physical, max_drift_ms)`
    #[kani::proof]
    fn observe_step_respects_drift_bound() {
        let state = any_valid_step();
        let physical = any_physical();
        let remote = encoded(any_valid_step());
        let max_drift = i64::from(kani::any::<u8>() % SPAN);
        let result = observe_step(state, physical, remote, max_drift);
        if let Ok((remote_wall, _)) = HlcTimestamp::from_stored(remote).map(HlcTimestamp::parts)
            && max_drift >= 0
            && check_physical(physical).is_ok()
            && remote_wall > physical.saturating_add(max_drift)
        {
            kani::cover!();
            assert!(result == Err(HlcError::RemoteTooFarAhead));
        }
        if let Ok(next) = result {
            kani::cover!();
            assert!(encoded(next) > encoded(state));
            assert!(encoded(next) > remote);
            assert!(next.0 <= physical.saturating_add(max_drift).max(state.0) + 1);
        }
    }

    /// K-10: encode and decode round trip over all valid components, and
    /// timestamps order exactly like their components.
    /// Bounds: components within 4 of zero or their maximum, no loops.
    /// Guards: baukit_sync::hlc::encode
    /// Guards: baukit_sync::hlc::timestamp::HlcTimestamp::from_stored
    /// Guards: baukit_sync::hlc::timestamp::HlcTimestamp::parts
    /// Mutant: crates/baukit-sync/src/hlc/timestamp.rs: `self.0 - 1` -> `self.0`
    #[kani::proof]
    fn encode_round_trips_and_order_is_lexicographic() {
        let left = any_valid_step();
        let right = any_valid_step();
        let (left_encoded, right_encoded) = (encoded(left), encoded(right));
        let left_stored = HlcTimestamp::from_stored(left_encoded);
        let right_stored = HlcTimestamp::from_stored(right_encoded);
        assert!(left_stored.is_ok_and(|stored| stored.parts() == left));
        assert!(left_stored.ok().cmp(&right_stored.ok()) == left.cmp(&right));
        kani::cover!(left < right);
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, cmp::Ordering};

    use serde::Deserialize;

    use super::{
        HlcError, HlcTimestamp, HybridLogicalClock, HybridLogicalClockState, MAX_ENCODED_TIMESTAMP,
        encode,
    };

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Vectors {
        encode: Vec<EncodeVector>,
        compare: Vec<CompareVector>,
        merge: Vec<MergeVector>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct EncodeVector {
        wall_time_ms: i64,
        counter: i64,
        timestamp: i64,
    }

    #[derive(Deserialize)]
    struct CompareVector {
        left: i64,
        right: i64,
        ordering: i8,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct MergeVector {
        device_id: String,
        initial: HybridLogicalClockState,
        physical_time_ms: i64,
        remote_timestamp: i64,
        expected_timestamp: i64,
        expected_state: HybridLogicalClockState,
    }

    #[test]
    fn advances_when_physical_time_stalls_or_moves_backward() {
        let physical = Cell::new(1_000);
        let mut clock = HybridLogicalClock::open("device-a", || physical.get(), None)
            .expect("clock should open");

        let first = clock.now().expect("first timestamp");
        let stalled = clock.now().expect("stalled timestamp");
        physical.set(900);
        let backward = clock.now().expect("backward timestamp");

        assert!(first < stalled && stalled < backward);
        assert_eq!(backward.parts(), (1_000, 2));
        baukit_test::assertions::check();
    }

    #[test]
    fn rolls_the_logical_counter_into_the_next_millisecond() {
        let state = HybridLogicalClockState {
            wall_time_ms: 1_000,
            counter: 999,
            device_id: "device-a".to_owned(),
        };
        let mut clock =
            HybridLogicalClock::open("device-a", || 1_000, Some(state)).expect("clock should open");

        assert_eq!(clock.now().map(HlcTimestamp::get), Ok(1_001_001));
        assert_eq!(
            clock.snapshot(),
            HybridLogicalClockState {
                wall_time_ms: 1_001,
                counter: 0,
                device_id: "device-a".to_owned(),
            }
        );
    }

    #[test]
    fn restores_matching_state_and_rejects_corrupt_state() {
        let restored = HybridLogicalClockState {
            wall_time_ms: 2_000,
            counter: 7,
            device_id: "device-a".to_owned(),
        };
        let mut clock = HybridLogicalClock::open("device-a", || 1_000, Some(restored))
            .expect("clock should open");
        assert_eq!(clock.now().map(HlcTimestamp::get), Ok(2_000_009));

        let corrupt = HybridLogicalClockState {
            wall_time_ms: MAX_ENCODED_TIMESTAMP,
            counter: 0,
            device_id: "device-a".to_owned(),
        };
        let mut reset = HybridLogicalClock::open("device-a", || 10, Some(corrupt))
            .expect("corrupt state should reset");
        assert_eq!(
            reset.snapshot().wall_time_ms,
            10,
            "corrupt state starts at physical time, not zero"
        );
        assert_eq!(reset.now().map(HlcTimestamp::get), Ok(10_002));
    }

    #[test]
    fn observe_rejects_remotes_beyond_the_drift_bound_without_changing_state() {
        let mut clock = HybridLogicalClock::open("device-a", || 1_000, None)
            .expect("clock")
            .with_max_drift_ms(500)
            .expect("drift");
        let before = clock.snapshot();
        let too_far = encode(1_501, 0).expect("encode");
        assert_eq!(clock.observe(too_far), Err(HlcError::RemoteTooFarAhead));
        assert_eq!(clock.snapshot(), before);
        assert_eq!(
            clock
                .observe(encode(1_500, 3).expect("encode"))
                .map(HlcTimestamp::get),
            Ok(1_500_005)
        );
        assert_eq!(
            clock.observe(MAX_ENCODED_TIMESTAMP),
            Err(HlcError::RemoteTooFarAhead)
        );
        assert!(
            clock.now().is_ok(),
            "a far-future remote must not wedge the clock"
        );
    }

    #[test]
    fn default_drift_bound_is_one_day_and_negative_bounds_are_rejected() {
        let day = 86_400_000;
        let mut clock = HybridLogicalClock::open("device-a", || 0, None).expect("clock");
        assert!(clock.observe(encode(day, 0).expect("encode")).is_ok());
        assert_eq!(
            clock.observe(encode(day + 1, 0).expect("encode")),
            Err(HlcError::RemoteTooFarAhead)
        );
        assert!(matches!(
            HybridLogicalClock::open("device-a", || 0, None)
                .expect("clock")
                .with_max_drift_ms(-1),
            Err(HlcError::InvalidMaxDrift)
        ));
        let mut zero_drift = HybridLogicalClock::open("device-a", || 100, None)
            .expect("clock")
            .with_max_drift_ms(0)
            .expect("zero drift bound must be accepted");
        assert!(zero_drift.observe(encode(100, 0).expect("encode")).is_ok());
        assert_eq!(
            zero_drift.observe(encode(101, 0).expect("encode")),
            Err(HlcError::RemoteTooFarAhead)
        );
        assert_eq!(encode(-1, 0), Err(HlcError::InvalidComponent));
        assert_eq!(encode(0, -1), Err(HlcError::InvalidComponent));
        assert_eq!(
            encode(0, super::COUNTERS_PER_MILLISECOND),
            Err(HlcError::InvalidComponent)
        );
    }

    #[test]
    fn observes_remote_time_and_preserves_state_on_invalid_input() {
        let mut clock =
            HybridLogicalClock::open("device-a", || 900, None).expect("clock should open");

        assert_eq!(
            clock.observe(1_000_006).map(HlcTimestamp::get),
            Ok(1_000_007)
        );
        let snapshot = clock.snapshot();
        assert_eq!(clock.observe(0), Err(HlcError::InvalidTimestamp));
        assert_eq!(clock.snapshot(), snapshot);
    }

    #[test]
    fn rejects_blank_device_ids_and_invalid_physical_time() {
        assert!(matches!(
            HybridLogicalClock::open("   ", || 0, None),
            Err(HlcError::EmptyDeviceId)
        ));

        let mut clock =
            HybridLogicalClock::open("device-a", || -1, None).expect("clock should open");
        assert_eq!(clock.now(), Err(HlcError::InvalidPhysicalClock));
        assert_eq!(
            clock.snapshot(),
            HybridLogicalClockState {
                wall_time_ms: 0,
                counter: 0,
                device_id: "device-a".to_owned(),
            }
        );
    }

    #[test]
    fn supports_the_maximum_encoded_value_and_reports_exhaustion() {
        assert_eq!(encode(9_007_199_254_740, 990), Ok(MAX_ENCODED_TIMESTAMP));
        assert_eq!(
            HlcTimestamp::from_stored(MAX_ENCODED_TIMESTAMP).map(HlcTimestamp::parts),
            Ok((9_007_199_254_740, 990))
        );
        assert_eq!(
            encode(9_007_199_254_740, 991),
            Err(HlcError::ExceedsSafeInteger)
        );

        let state = HybridLogicalClockState {
            wall_time_ms: 9_007_199_254_740,
            counter: 990,
            device_id: "device-a".to_owned(),
        };
        let mut clock = HybridLogicalClock::open("device-a", || 0, Some(state))
            .expect("maximum state should open");
        assert_eq!(clock.now(), Err(HlcError::ExceedsSafeInteger));
        assert_eq!(
            encode(clock.snapshot().wall_time_ms, clock.snapshot().counter),
            Ok(MAX_ENCODED_TIMESTAMP)
        );
    }

    #[test]
    fn matches_shared_cross_runtime_vectors() {
        let vectors: Vectors =
            serde_json::from_str(include_str!("../../../../fixtures/hlc/vectors-v1.json"))
                .expect("shared HLC vectors must be valid JSON");

        for vector in vectors.encode {
            assert_eq!(
                encode(vector.wall_time_ms, vector.counter),
                Ok(vector.timestamp)
            );
            assert_eq!(
                HlcTimestamp::from_stored(vector.timestamp).map(HlcTimestamp::parts),
                Ok((vector.wall_time_ms, vector.counter))
            );
        }
        for vector in vectors.compare {
            let expected = match vector.ordering {
                -1 => Ordering::Less,
                0 => Ordering::Equal,
                1 => Ordering::Greater,
                value => panic!("invalid vector ordering {value}"),
            };
            let left = HlcTimestamp::from_stored(vector.left).expect("left");
            let right = HlcTimestamp::from_stored(vector.right).expect("right");
            assert_eq!(left.cmp(&right), expected);
        }
        for vector in vectors.merge {
            let physical_time_ms = vector.physical_time_ms;
            let mut clock = HybridLogicalClock::open(
                vector.device_id,
                move || physical_time_ms,
                Some(vector.initial),
            )
            .expect("vector clock state should open");
            assert_eq!(
                clock
                    .observe(vector.remote_timestamp)
                    .map(HlcTimestamp::get),
                Ok(vector.expected_timestamp)
            );
            assert_eq!(clock.snapshot(), vector.expected_state);
        }
    }
}
