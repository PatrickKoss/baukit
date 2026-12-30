//! One trace line per model step, shared by [`SyncTrace`](super::SyncTrace) and the driver.

use baukit_trace::{TraceRecord, TraceSink, report_lost_events};
use uuid::Uuid;

use super::{
    PullIsolation,
    protocol::{is_modeled, isolation_name},
};

const MODEL: &str = "SyncPull";
/// `NoPass` in `SyncPull.tla`: the page returned no `horizonRevision`.
const NO_PASS: i64 = -1;

/// The owner a pull line belongs to and the device that pulls, if named.
pub(super) struct Puller<'a> {
    pub(super) owner: Uuid,
    pub(super) client: Option<&'a str>,
}

impl Puller<'_> {
    fn record(&self, event: &str) -> TraceRecord {
        let record = TraceRecord::new(MODEL, "client", event).arg("owner", self.owner.to_string());
        match self.client {
            Some(client) => record.arg("client", client),
            None => record,
        }
    }
}

/// The model's table, 1 or 2, of a table index.
pub(super) fn model_table(table: usize) -> Result<i64, String> {
    match table {
        0 => Ok(1),
        1 => Ok(2),
        _ => Err(format!("table index {table}: the model has two tables")),
    }
}

/// One row that a revision stamped, by its number and the model's table.
#[derive(Clone, Copy)]
pub(super) struct StampedRow {
    pub(super) number: i64,
    pub(super) table: i64,
    pub(super) live: bool,
}

/// One committed transaction: each revision it took and the rows stamped with it, in id order.
pub(super) async fn write<S: TraceSink + Sync>(
    sink: &S,
    owner: Uuid,
    writes: &[(i64, Vec<StampedRow>)],
) {
    let record = match writes {
        [] => return,
        [(revision, rows)] => one_revision(*revision, rows),
        [.., (last, _)] => several_revisions(*last, writes),
    };
    let Some(record) = record else {
        let rows: Vec<usize> = writes.iter().map(|(_, rows)| rows.len()).collect();
        report_lost_events(format_args!(
            "SyncPull has no write with {rows:?} rows per revision"
        ));
        return;
    };
    sink.emit(record.arg("owner", owner.to_string())).await;
}

fn one_revision(revision: i64, rows: &[StampedRow]) -> Option<TraceRecord> {
    let record = match rows {
        [row] => TraceRecord::new(MODEL, "writer", "WriteOne")
            .arg("live", row.live)
            .arg("row", row.number)
            .arg("table", row.table),
        [first, second] if first.live && second.live => {
            TraceRecord::new(MODEL, "writer", "WriteSameRev")
                .arg("row1", first.number)
                .arg("row2", second.number)
                .arg("table1", first.table)
                .arg("table2", second.table)
        }
        _ => return None,
    };
    Some(record.state("counter", revision))
}

/// Entry `i` of each list is one stamp, in the order of the transaction.
fn several_revisions(last: i64, writes: &[(i64, Vec<StampedRow>)]) -> Option<TraceRecord> {
    let (mut live, mut revs, mut numbers, mut tables) = (vec![], vec![], vec![], vec![]);
    for (revision, rows) in writes {
        if !is_modeled(rows.len(), rows.iter().all(|row| row.live)) {
            return None;
        }
        for row in rows {
            live.push(row.live);
            revs.push(*revision);
            numbers.push(row.number);
            tables.push(row.table);
        }
    }
    let record = TraceRecord::new(MODEL, "writer", "WriteRevs")
        .arg("live", live)
        .arg("revs", revs)
        .arg("rows", numbers)
        .arg("tables", tables)
        .state("counter", last);
    Some(record)
}

pub(super) async fn erase<S: TraceSink + Sync>(sink: &S, owner: Uuid, revision: i64) {
    let record = TraceRecord::new(MODEL, "eraser", "Erase")
        .arg("owner", owner.to_string())
        .state("counter", revision)
        .state("horizon", revision);
    sink.emit(record).await;
}

/// `rows` in revision order; the horizon goes on the last line.
pub(super) async fn purge<S: TraceSink + Sync>(sink: &S, owner: Uuid, rows: &[i64], horizon: i64) {
    let owner = owner.to_string();
    let Some((last, earlier)) = rows.split_last() else {
        return;
    };
    let purge = |row: i64| {
        TraceRecord::new(MODEL, "purger", "Purge")
            .arg("owner", owner.as_str())
            .arg("row", row)
    };
    for row in earlier {
        sink.emit(purge(*row)).await;
    }
    sink.emit(purge(*last).state("horizon", horizon)).await;
}

/// `hi` is `None` when the guard answered `resync_required`.
pub(super) async fn begin<S: TraceSink + Sync>(
    sink: &S,
    puller: Puller<'_>,
    isolation: PullIsolation,
    hi: Option<i64>,
) {
    let record = puller
        .record("Begin")
        .arg("isolation", isolation_name(isolation))
        .arg("resync", hi.is_none());
    let record = match hi {
        Some(hi) => record.state("hi", hi),
        None => record,
    };
    sink.emit(record).await;
}

/// Each row is `(row, rev, live)`, in key order.
pub(super) async fn read_table<S: TraceSink + Sync>(
    sink: &S,
    puller: Puller<'_>,
    table: i64,
    limit: i64,
    rows: &[(i64, i64, bool)],
) {
    let count = i64::try_from(rows.len()).unwrap_or(i64::MAX);
    let record = puller
        .record("ReadTable")
        .arg("limit", limit)
        .arg("rows", count)
        .arg("table", table);
    sink.emit(record).await;
    for &(number, rev, live) in rows {
        let record = puller
            .record("ReadRow")
            .arg("row", number)
            .arg("table", table)
            .state("live", live)
            .state("rev", rev);
        sink.emit(record).await;
    }
}

pub(super) async fn abort<S: TraceSink + Sync>(sink: &S, puller: Puller<'_>) {
    sink.emit(puller.record("Abort")).await;
}

/// `cursor_row` is `None` for a drained page.
pub(super) async fn finish<S: TraceSink + Sync>(
    sink: &S,
    puller: Puller<'_>,
    cursor_rev: i64,
    cursor_row: Option<i64>,
    pass: Option<i64>,
) {
    let record = puller
        .record("Finish")
        .arg("drained", cursor_row.is_none())
        .state("cursor_rev", cursor_rev)
        .state("pass", pass.unwrap_or(NO_PASS));
    let record = match cursor_row {
        Some(cursor_row) => record.state("cursor_row", cursor_row),
        None => record,
    };
    sink.emit(record).await;
}
