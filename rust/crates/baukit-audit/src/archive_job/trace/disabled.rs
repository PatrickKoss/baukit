use uuid::Uuid;

use super::super::ownership::Held;
use crate::ArchiveError;

pub(in super::super) const fn claim_started() {}
pub(in super::super) const fn value_proposed(_: Uuid, _: bool) {}
pub(in super::super) const fn claim_put(_: &Result<(), ArchiveError>) {}
pub(in super::super) const fn next_checked(_: Held) {}
pub(in super::super) const fn last_checked(_: Held) {}
pub(in super::super) const fn marker_checked(_: Held) {}
pub(in super::super) const fn claim_recorded(_: i64) {}
pub(in super::super) const fn marked(_: bool) {}
pub(in super::super) const fn claim_deleted(_: i64) {}
pub(in super::super) const fn claim_forgotten(_: i64) {}
pub(in super::super) const fn claimed(_: bool) {}
pub(in super::super) const fn segment_begun() {}
pub(in super::super) const fn objects_written() {}
pub(in super::super) const fn segment_given_up() {}
pub(in super::super) const fn segment_committed() {}
pub(in super::super) const fn segment_deleted() {}
pub(in super::super) const fn run_started() {}
pub(in super::super) const fn chain_archived(_: &str) {}
pub(in super::super) const fn chain_failed(_: &str, _: bool) {}
pub(in super::super) const fn nothing_due() {}
