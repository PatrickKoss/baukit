//! The CLI's system clock adapter. `baukit check`'s `rust-ambient-time-rng` rule allows the
//! system clock only here.

use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};

/// Seconds since the Unix epoch, read from the system clock.
///
/// # Errors
///
/// Fails when the system clock is before 1970.
pub fn unix_seconds() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("system clock is before 1970")?
        .as_secs())
}
