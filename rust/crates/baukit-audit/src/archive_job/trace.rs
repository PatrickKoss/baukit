//! The steps of the archive job in the words of `models/ArchiveOwner` and `models/ArchiveHoldBack`. Without the
//! feature `trace-validation` every call is empty.

#[cfg(not(feature = "trace-validation"))]
mod disabled;
#[cfg(feature = "trace-validation")]
mod enabled;

#[cfg(not(feature = "trace-validation"))]
pub(super) use disabled::*;
#[cfg(feature = "trace-validation")]
pub(super) use enabled::*;
