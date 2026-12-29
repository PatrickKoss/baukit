use std::time::Duration;

/// Entries stay in PostgreSQL for three months.
pub(super) const HOT_DAYS: i32 = 92;
/// How many days of entries a segment holds. A chain is due when a whole segment is old enough.
pub(super) const SPAN_DAYS: i32 = 7;
/// The age at which the oldest entry of a chain makes it due.
pub(super) const DUE_DAYS: i32 = HOT_DAYS + SPAN_DAYS;
/// A run commits within this time or not at all, and starts no `put` afterwards.
pub(super) const RUN_TIME: Duration = Duration::from_secs(30 * 60);
/// The last transaction of a run keeps the appends of a tenant waiting while it deletes these rows.
pub(super) const BATCH_ROWS: i64 = 5_000;
pub(super) const MAX_BATCH_BYTES: i64 = 32 * 1024 * 1024;
/// How many segments one call archives.
pub(super) const MAX_SEGMENTS: usize = 200;
/// How long a chain waits after a run failed on it.
pub(super) const HOLD_BACK_DAYS: i32 = 1;
