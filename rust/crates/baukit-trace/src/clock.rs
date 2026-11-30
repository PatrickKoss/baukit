use crate::error::TraceError;

/// Lamport clock: `tick` before a local event, `observe` when a message arrives.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LamportClock {
    time: u64,
}

impl LamportClock {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn now(self) -> u64 {
        self.time
    }

    /// Advances for a local event and returns its timestamp.
    ///
    /// # Errors
    /// Returns [`TraceError::OutOfRange`] when the clock would pass `u64::MAX`.
    pub fn tick(&mut self) -> Result<u64, TraceError> {
        self.time = self.time.checked_add(1).ok_or(TraceError::OutOfRange {
            field: "clock",
            value: self.time,
        })?;
        Ok(self.time)
    }

    /// Merges a received timestamp: the clock moves to `max(local, remote) + 1`.
    ///
    /// # Errors
    /// Returns [`TraceError::OutOfRange`] when the clock would pass `u64::MAX`.
    pub fn observe(&mut self, remote: u64) -> Result<u64, TraceError> {
        self.time = self.time.max(remote);
        self.tick()
    }
}

/// Per-file line counter starting at 1.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SeqCounter {
    last: u64,
}

impl SeqCounter {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the next sequence number.
    ///
    /// # Errors
    /// Returns [`TraceError::OutOfRange`] when the counter would pass `u64::MAX`.
    pub fn next_seq(&mut self) -> Result<u64, TraceError> {
        self.last = self.last.checked_add(1).ok_or(TraceError::OutOfRange {
            field: "seq",
            value: self.last,
        })?;
        Ok(self.last)
    }
}
