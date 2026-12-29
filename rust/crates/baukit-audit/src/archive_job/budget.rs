use std::time::{Duration, Instant};

use baukit_core::clock::Clock;

/// How long a loop may start new work. What it started it finishes.
#[derive(Debug)]
pub(super) struct Budget<'a, C> {
    clock: &'a C,
    end: Option<Instant>,
}

impl<'a, C: Clock> Budget<'a, C> {
    pub(super) fn new(clock: &'a C, time: Duration) -> Self {
        Self {
            clock,
            end: clock.instant().checked_add(time),
        }
    }

    pub(super) fn is_over(&self) -> bool {
        self.end.is_some_and(|end| self.clock.instant() >= end)
    }
}
