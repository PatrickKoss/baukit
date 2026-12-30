use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use baukit_trace::TraceRecord;
use uuid::Uuid;

use super::super::ownership::Held;
use crate::ArchiveError;

const OWNER: &str = "ArchiveOwner";
const HOLD_BACK: &str = "ArchiveHoldBack";

tokio::task_local! {
    static RECORDER: Recorder;
}

/// Keeps the lines of one model in the order of their steps. Clones share them.
#[derive(Clone, Debug, Default)]
pub(in super::super) struct Recorder {
    model: &'static str,
    node: &'static str,
    lines: Arc<Mutex<Vec<TraceRecord>>>,
    names: Arc<Mutex<Vec<String>>>,
}

#[cfg(test)]
impl Recorder {
    pub(in super::super) fn new(model: &'static str, node: &'static str) -> Self {
        Self {
            model,
            node,
            ..Self::default()
        }
    }

    /// Records into the same lines under another node.
    pub(in super::super) fn at(&self, node: &'static str) -> Self {
        Self {
            node,
            ..self.clone()
        }
    }

    /// Records every step of `run`.
    pub(in super::super) async fn during<F: Future>(&self, run: F) -> F::Output {
        RECORDER.scope(self.clone(), run).await
    }

    pub(in super::super) fn take(&self) -> Vec<TraceRecord> {
        std::mem::take(&mut *locked(&self.lines))
    }
}

impl Recorder {
    pub(in super::super) fn add(&self, line: TraceRecord) {
        locked(&self.lines).push(line);
    }

    /// Numbers the names from 1 in the order in which they came.
    pub(in super::super) fn number(&self, name: &str) -> i64 {
        let mut names = locked(&self.names);
        let known = names.iter().position(|known| known == name);
        let index = known.unwrap_or_else(|| {
            names.push(name.to_owned());
            names.len().saturating_sub(1)
        });
        i64::try_from(index).unwrap_or(i64::MAX).saturating_add(1)
    }
}

/// A panic of another holder leaves these lists usable.
fn locked<T>(list: &Mutex<T>) -> MutexGuard<'_, T> {
    list.lock().unwrap_or_else(PoisonError::into_inner)
}

fn write(model: &str, line: impl FnOnce(&Recorder) -> TraceRecord) {
    let recorder = RECORDER.try_with(Clone::clone).unwrap_or_default();
    if recorder.model == model {
        recorder.add(line(&recorder));
    }
}

const fn name_of(found: Held) -> &'static str {
    match found {
        Held::Own => "own",
        Held::Other => "other",
        Held::Nothing => "nothing",
    }
}

pub(in super::super) fn claim_started() {
    write(OWNER, |run| TraceRecord::new(OWNER, run.node, "Start"));
}

/// `fresh` is false for a value that was in the row already.
pub(in super::super) fn value_proposed(value: Uuid, fresh: bool) {
    write(OWNER, |run| {
        TraceRecord::new(OWNER, run.node, "Propose")
            .arg("fresh", fresh)
            .state("value", run.number(&value.to_string()))
    });
}

pub(in super::super) fn claim_put(put: &Result<(), ArchiveError>) {
    let answer = match put {
        Ok(()) => "made",
        Err(ArchiveError::AlreadyExists) => "taken",
        Err(_) => "lost",
    };
    write(OWNER, |run| {
        TraceRecord::new(OWNER, run.node, "Put").arg("answer", answer)
    });
}

pub(in super::super) fn next_checked(found: Held) {
    write(OWNER, |run| {
        TraceRecord::new(OWNER, run.node, "CheckNext").state("found", name_of(found))
    });
}

fn check_last(found: &'static str) {
    write(OWNER, |run| {
        TraceRecord::new(OWNER, run.node, "CheckLast").state("found", found)
    });
}

pub(in super::super) fn last_checked(found: Held) {
    check_last(name_of(found));
}

pub(in super::super) fn marker_checked(found: Held) {
    check_last(match found {
        Held::Nothing => "first",
        Held::Own | Held::Other => "marker",
    });
}

pub(in super::super) fn claim_recorded(number: i64) {
    write(OWNER, |run| {
        TraceRecord::new(OWNER, run.node, "Record").state("number", number)
    });
}

pub(in super::super) fn marked(made: bool) {
    write(OWNER, |run| {
        TraceRecord::new(OWNER, run.node, "Mark").arg("made", made)
    });
}

pub(in super::super) fn claim_deleted(number: i64) {
    write(OWNER, |run| {
        TraceRecord::new(OWNER, run.node, "Forget").arg("number", number)
    });
}

pub(in super::super) fn claim_forgotten(number: i64) {
    write(OWNER, |run| {
        TraceRecord::new(OWNER, run.node, "Forgotten").state("forgotten", number)
    });
}

pub(in super::super) fn claimed(fresh: bool) {
    write(OWNER, |run| {
        TraceRecord::new(OWNER, run.node, "Claimed").state("counts", fresh)
    });
}

pub(in super::super) fn segment_begun() {
    write(OWNER, |run| {
        TraceRecord::new(OWNER, run.node, "BeginSegment")
    });
}

pub(in super::super) fn objects_written() {
    write(OWNER, |run| TraceRecord::new(OWNER, run.node, "PutObject"));
}

pub(in super::super) fn segment_given_up() {
    write(OWNER, |run| TraceRecord::new(OWNER, run.node, "GiveUp"));
}

pub(in super::super) fn segment_committed() {
    write(OWNER, |run| TraceRecord::new(OWNER, run.node, "Commit"));
}

pub(in super::super) fn segment_deleted() {
    write(OWNER, |run| TraceRecord::new(OWNER, run.node, "Delete"));
}

pub(in super::super) fn run_started() {
    write(HOLD_BACK, |run| {
        TraceRecord::new(HOLD_BACK, run.node, "Start")
    });
}

pub(in super::super) fn chain_archived(chain: &str) {
    write(HOLD_BACK, |run| {
        TraceRecord::new(HOLD_BACK, run.node, "Archive").arg("chain", run.number(chain))
    });
}

pub(in super::super) fn chain_failed(chain: &str, ends: bool) {
    write(HOLD_BACK, |run| {
        TraceRecord::new(HOLD_BACK, run.node, "Fail")
            .arg("chain", run.number(chain))
            .state("ends", ends)
    });
}

pub(in super::super) fn nothing_due() {
    write(HOLD_BACK, |run| {
        TraceRecord::new(HOLD_BACK, run.node, "NothingDue")
    });
}
