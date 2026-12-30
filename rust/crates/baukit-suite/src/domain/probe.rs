use super::{DeliveryAction, DeliveryHealth, LinkStatus, SUITE_CIRCUIT_FAILURES, SuiteLink};
use crate::error_codes::SuiteErrorCode;
use jiff::Timestamp;
use std::time::Duration;

/// The first probe of a disabled link waits this long; each failed probe doubles it.
pub const SUITE_FIRST_PROBE_DELAY: Duration = Duration::from_secs(3_600);
/// The longest wait between probes of a disabled link.
pub const SUITE_MAX_PROBE_DELAY: Duration = Duration::from_secs(86_400);
/// A claimed probe without a stored result this long after its claim is abandoned: the process
/// stopped, or storing the result failed. Until then the call may still be on its way.
pub const SUITE_PROBE_RESULT_WAIT: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeliveryState {
    pub status: LinkStatus,
    pub health: DeliveryHealth,
    pub consecutive_failures: u32,
    pub next_probe_at: Option<Timestamp>,
    pub failed_probes: u32,
}

impl From<&SuiteLink> for DeliveryState {
    fn from(link: &SuiteLink) -> Self {
        Self {
            status: link.status,
            health: link.delivery_health,
            consecutive_failures: link.consecutive_failures,
            next_probe_at: link.next_probe_at,
            failed_probes: link.failed_probes,
        }
    }
}

/// The link state after a finished delivery attempt at `now`. A delivery,
/// including a probe, makes the link healthy. Each failed attempt counts toward
/// [`SUITE_CIRCUIT_FAILURES`]; reaching it disables the link and schedules the
/// first probe. A deferred attempt never reached the peer, so it changes
/// nothing, except that a probe claimed at `now` is due again.
pub fn after_delivery(
    state: DeliveryState,
    action: DeliveryAction,
    now: Timestamp,
) -> DeliveryState {
    match action {
        DeliveryAction::Delivered => DeliveryState {
            status: state.status,
            health: DeliveryHealth::Healthy,
            consecutive_failures: 0,
            next_probe_at: None,
            failed_probes: 0,
        },
        DeliveryAction::Revoked => DeliveryState {
            status: LinkStatus::Revoked,
            ..state
        },
        DeliveryAction::Unauthorized => failed(
            DeliveryState {
                status: LinkStatus::NeedsAttention,
                health: DeliveryHealth::NeedsAttention,
                ..state
            },
            now,
        ),
        DeliveryAction::Retry { .. } | DeliveryAction::Rejected => failed(state, now),
        DeliveryAction::Deferred { .. } => release_probe(state, now),
        DeliveryAction::LinkMissing
        | DeliveryAction::LinkRevoked
        | DeliveryAction::Disabled
        | DeliveryAction::Withheld => state,
    }
}

fn failed(state: DeliveryState, now: Timestamp) -> DeliveryState {
    if state.health == DeliveryHealth::Disabled {
        return state;
    }
    let consecutive_failures = state.consecutive_failures.saturating_add(1);
    if consecutive_failures >= SUITE_CIRCUIT_FAILURES {
        return DeliveryState {
            health: DeliveryHealth::Disabled,
            consecutive_failures,
            next_probe_at: Some(later(now, probe_delay(0))),
            failed_probes: 0,
            ..state
        };
    }
    DeliveryState {
        health: match state.health {
            DeliveryHealth::NeedsAttention => DeliveryHealth::NeedsAttention,
            _ => DeliveryHealth::Degraded,
        },
        consecutive_failures,
        ..state
    }
}

/// The wait before the probe after `failed_probes` failed ones: one hour,
/// doubling, at most [`SUITE_MAX_PROBE_DELAY`].
pub fn probe_delay(failed_probes: u32) -> Duration {
    2_u32
        .checked_pow(failed_probes)
        .and_then(|factor| SUITE_FIRST_PROBE_DELAY.checked_mul(factor))
        .map_or(SUITE_MAX_PROBE_DELAY, |delay| {
            delay.min(SUITE_MAX_PROBE_DELAY)
        })
}

impl SuiteLink {
    /// Whether a delivery at `now` may claim the probe: one is due, or the last claim is abandoned.
    pub(crate) fn probe_claimable(&self, now: Timestamp) -> bool {
        self.probe_due(now)
            || self
                .probe_without_result()
                .is_some_and(|claimed_at| later(claimed_at, SUITE_PROBE_RESULT_WAIT) <= now)
    }

    /// How long a delivery at `now` waits: until the probe on its way is abandoned, or until the next
    /// probe when that is due within [`SUITE_PROBE_RESULT_WAIT`]. A delivery that started later can
    /// have claimed the probe and given it back at its own, later time.
    pub(crate) fn probe_wait(&self, now: Timestamp) -> Option<Duration> {
        let wait_until = |at: Timestamp| {
            Duration::try_from(at.duration_since(now))
                .ok()
                .filter(|wait| !wait.is_zero())
        };
        if let Some(claimed_at) = self.probe_without_result() {
            return wait_until(later(claimed_at, SUITE_PROBE_RESULT_WAIT));
        }
        if self.status != LinkStatus::Active || self.delivery_health != DeliveryHealth::Disabled {
            return None;
        }
        wait_until(self.next_probe_at?).filter(|wait| *wait <= SUITE_PROBE_RESULT_WAIT)
    }

    /// The time of the last probe claim, unless its result is stored. A failed probe stores its
    /// claim time as `last_failure_at`; a delivered or deferred one ends the claim.
    fn probe_without_result(&self) -> Option<Timestamp> {
        if self.status != LinkStatus::Active
            || self.delivery_health != DeliveryHealth::Disabled
            || self.failed_probes == 0
        {
            return None;
        }
        let delay = jiff::SignedDuration::try_from(probe_delay(self.failed_probes)).ok()?;
        let claimed_at = self.next_probe_at?.checked_sub(delay).ok()?;
        let has_failed = self
            .last_failure_at
            .is_some_and(|at| at >= claimed_at || same_microsecond(at, claimed_at));
        (!has_failed).then_some(claimed_at)
    }
}

/// The probe schedule after claiming a probe at `now`. The claim counts as a
/// failure until the probe is delivered, so a crash mid-probe cannot speed up the schedule.
pub fn claim_probe(state: DeliveryState, now: Timestamp) -> DeliveryState {
    DeliveryState {
        next_probe_at: Some(later(
            now,
            probe_delay(state.failed_probes.saturating_add(1)),
        )),
        failed_probes: state.failed_probes.saturating_add(1),
        ..state
    }
}

/// Undoes [`claim_probe`] at `now`. A state that another claim or a delivery
/// has changed since then stays as it is.
fn release_probe(state: DeliveryState, now: Timestamp) -> DeliveryState {
    let claimed_until = later(now, probe_delay(state.failed_probes));
    let is_claimed_now = state.health == DeliveryHealth::Disabled
        && state
            .next_probe_at
            .is_some_and(|at| same_microsecond(at, claimed_until));
    match state.failed_probes.checked_sub(1) {
        Some(failed_probes) if is_claimed_now => DeliveryState {
            next_probe_at: Some(now),
            failed_probes,
            ..state
        },
        _ => state,
    }
}

/// PostgreSQL keeps microseconds, so a stored time differs from the original by under one.
pub(crate) fn same_microsecond(stored: Timestamp, original: Timestamp) -> bool {
    const NANOS_PER_MICRO: i128 = 1_000;
    (stored.as_nanosecond() - original.as_nanosecond()).abs() < NANOS_PER_MICRO
}

fn later(now: Timestamp, delay: Duration) -> Timestamp {
    jiff::SignedDuration::try_from(delay)
        .ok()
        .and_then(|delay| now.checked_add(delay).ok())
        .unwrap_or(Timestamp::MAX)
}

impl DeliveryAction {
    /// The code stored as the link's last failure: the permanent code, or
    /// `suite_peer_unreachable` for a retry.
    pub const fn failure_code(self) -> Option<&'static str> {
        match self {
            Self::Retry { .. } => Some(SuiteErrorCode::SuitePeerUnreachable.as_str()),
            _ => self.permanent_code(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEFERRED: DeliveryAction = DeliveryAction::Deferred {
        after: Duration::from_secs(30),
    };

    fn at(text: &str) -> Timestamp {
        text.parse().expect("valid fixture")
    }

    fn disabled(failed_probes: u32, next_probe_at: &str) -> DeliveryState {
        DeliveryState {
            status: LinkStatus::Active,
            health: DeliveryHealth::Disabled,
            consecutive_failures: SUITE_CIRCUIT_FAILURES,
            next_probe_at: Some(at(next_probe_at)),
            failed_probes,
        }
    }

    #[test]
    fn a_deferred_probe_is_due_again_and_the_next_failure_waits_as_long_as_before() {
        let now = at("2026-10-06T10:00:00.123456789Z");
        for failed_probes in [0, 1, 4, 5, 9] {
            let due = disabled(failed_probes, "2026-10-06T10:00:00Z");
            let claimed = claim_probe(due, now);
            let deferred = after_delivery(claimed, DEFERRED, now);
            assert_eq!(
                (deferred.failed_probes, deferred.next_probe_at),
                (failed_probes, Some(now))
            );
            assert_eq!(claim_probe(deferred, now), claimed);
        }
    }

    #[test]
    fn a_deferral_leaves_a_claim_of_another_attempt_alone() {
        let first = at("2026-10-06T10:00:00Z");
        let second = at("2026-10-06T12:00:00Z");
        let claimed = claim_probe(disabled(0, "2026-10-06T10:00:00Z"), first);
        let claimed_again = claim_probe(claimed, second);
        assert_eq!(
            after_delivery(claimed_again, DEFERRED, first),
            claimed_again
        );

        let never_probed = disabled(0, "2026-10-06T10:00:00Z");
        assert_eq!(
            after_delivery(never_probed, DEFERRED, at("2026-10-06T09:00:00Z")),
            never_probed
        );

        let healed = after_delivery(claimed, DeliveryAction::Delivered, first);
        assert_eq!(after_delivery(healed, DEFERRED, first), healed);
    }

    #[test]
    fn a_stored_claim_without_nanoseconds_is_still_this_claim() {
        let now = at("2026-10-06T10:00:00.123456789Z");
        let claimed = DeliveryState {
            next_probe_at: Some(at("2026-10-06T12:00:00.123456Z")),
            ..claim_probe(disabled(0, "2026-10-06T10:00:00Z"), now)
        };
        assert_eq!(after_delivery(claimed, DEFERRED, now).failed_probes, 0);
    }
}
