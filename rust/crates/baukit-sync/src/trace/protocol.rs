//! The always-on half of every SyncPull step: one `baukit::protocol` span
//! event with enum states and counts, never an owner, client or row id.

use std::num::NonZeroUsize;

use baukit_trace::protocol_event;

use super::{PullGuardError, PullIsolation, PullWindow, RevisionWrite};

const MODEL: &str = "SyncPull";

pub(super) const fn isolation_name(isolation: PullIsolation) -> &'static str {
    match isolation {
        PullIsolation::ReadCommitted => "RC",
        PullIsolation::RepeatableRead => "RR",
    }
}

/// A guard that failed on its database logs nothing: no model step ran.
pub(super) fn begin(isolation: PullIsolation, window: &Result<PullWindow, PullGuardError>) {
    let resync = match window {
        Ok(_) => false,
        Err(PullGuardError::Cursor(_)) => true,
        Err(PullGuardError::Database(_)) => return,
    };
    protocol_event!(MODEL, "client", "Begin", {
        isolation: isolation_name(isolation),
        resync: resync,
    });
}

pub(super) fn read_table(table: usize, limit: NonZeroUsize, rows: usize) {
    protocol_event!(MODEL, "client", "ReadTable", {
        limit: limit.get(),
        rows: rows,
        table: table,
    });
}

pub(super) fn finish(more: bool) {
    protocol_event!(MODEL, "client", "Finish", { more: more });
}

pub(super) fn abort() {
    protocol_event!(MODEL, "client", "Abort");
}

/// Several revisions of one transaction are one event, a single one is named by its rows.
pub(super) fn write(writes: &[RevisionWrite<'_>]) {
    let modeled = writes
        .iter()
        .all(|write| is_modeled(write.rows.len(), write.rows.iter().all(|row| row.live)));
    match writes {
        [write] if modeled && write.rows.len() == 1 => {
            protocol_event!(MODEL, "writer", "WriteOne");
        }
        [_] if modeled => protocol_event!(MODEL, "writer", "WriteSameRev"),
        [_, _, ..] if modeled => {
            protocol_event!(MODEL, "writer", "WriteRevs", { revisions: writes.len() });
        }
        _ => {}
    }
}

/// The model stamps one row, or two live rows, with one revision.
pub(super) const fn is_modeled(rows: usize, all_live: bool) -> bool {
    rows == 1 || (rows == 2 && all_live)
}

pub(super) fn erase() {
    protocol_event!(MODEL, "eraser", "Erase");
}

pub(super) fn purge(count: u64) {
    if count > 0 {
        protocol_event!(MODEL, "purger", "Purge", { count: count });
    }
}
