use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, PoisonError},
    time::Instant,
};

use baukit_core::{
    capture::{CassetteHeader, is_recording},
    clock::{Clock, Timestamp},
};

use crate::SimClock;

/// [`Clock`] that returns a cassette's recorded readings in order.
///
/// Only code that handles the replayed request takes a reading, as only that
/// code recorded one. Startup code and spawned tasks see wall time from the
/// cassette's `recorded_at` on. So does every reading after the last recorded
/// one, but never a time before it.
#[derive(Clone, Debug)]
pub struct ReplayClock {
    readings: Arc<Mutex<Readings>>,
    fallback: SimClock,
}

#[derive(Debug)]
struct Readings {
    left: VecDeque<Timestamp>,
    last: Timestamp,
}

impl ReplayClock {
    pub(super) fn new(header: &CassetteHeader) -> Self {
        Self {
            readings: Arc::new(Mutex::new(Readings {
                left: header.clock.iter().copied().collect(),
                last: header.recorded_at,
            })),
            fallback: SimClock::starting_at(header.recorded_at),
        }
    }
}

impl Clock for ReplayClock {
    fn now(&self) -> Timestamp {
        if !is_recording() {
            return self.fallback.now();
        }
        let mut readings = self.readings.lock().unwrap_or_else(PoisonError::into_inner);
        match readings.left.pop_front() {
            Some(reading) => {
                readings.last = reading;
                reading
            }
            None => self.fallback.now().max(readings.last),
        }
    }

    fn instant(&self) -> Instant {
        self.fallback.instant()
    }
}
