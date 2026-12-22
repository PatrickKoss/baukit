use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::future::Future;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

use crate::clock::{LamportClock, SeqCounter};
use crate::encode::{encode_line, is_name};
use crate::error::TraceError;
use crate::record::TraceRecord;

/// Environment variable that names the trace output directory.
pub const TRACE_DIR_ENV: &str = "BAUKIT_TRACE_DIR";

const TRACE_LOST_MESSAGE: &str = "baukit-trace lost events after an error";

/// Tells whoever collects the traces that this process lost an event, by a line on stderr with a
/// fixed text and `reason`. `scripts/trace-e2e.sh` fails a run whose service logs hold that text,
/// because TLC accepts a trace that ends early.
///
/// The file sink calls it for its first error. Call it where traced code drops an event before the
/// sink sees it, and only when the step the event describes took place. `reason` lands in a log, so
/// leave out secrets and personal data. Without the `trace-validation` feature it does nothing.
#[cfg(feature = "trace-validation")]
pub fn report_lost_events(reason: impl std::fmt::Display) {
    write_lost_events(reason);
}

/// Without the `trace-validation` feature there are no events to lose.
#[cfg(not(feature = "trace-validation"))]
pub fn report_lost_events(_reason: impl std::fmt::Display) {}

/// A closed stderr leaves nobody to tell.
fn write_lost_events(reason: impl std::fmt::Display) {
    let _ = writeln!(std::io::stderr().lock(), "{TRACE_LOST_MESSAGE}: {reason}");
}

/// Port for writing trace events.
///
/// `emit` never fails for the caller, so instrumented code needs no error
/// path. The first failure is kept, later events are dropped, and `finish`
/// returns it so the test fails instead of handing TLC a truncated trace. TLC
/// accepts every prefix of a legal trace, so a file sink also writes the line
/// of [`report_lost_events`] to stderr at once, for a process that never calls
/// `finish`.
pub trait TraceSink {
    fn emit(&self, record: TraceRecord) -> impl Future<Output = ()> + Send;

    /// Writes an event whose `seq` the caller took from a shared source, such as
    /// `nextval('baukit_trace_seq')` in the statement that committed it.
    fn emit_with_seq(&self, record: TraceRecord, seq: u64) -> impl Future<Output = ()> + Send;

    /// Ticks the Lamport clock for a message this process sends and returns
    /// the timestamp to carry with it.
    fn send_clock(&self) -> impl Future<Output = u64> + Send;

    /// Merges a Lamport timestamp received from another process.
    fn observe_clock(&self, remote: u64) -> impl Future<Output = ()> + Send;

    /// Returns the first error since the sink was created.
    fn finish(&self) -> impl Future<Output = Result<(), TraceError>> + Send;
}

impl<T: TraceSink + Sync> TraceSink for &T {
    fn emit(&self, record: TraceRecord) -> impl Future<Output = ()> + Send {
        (**self).emit(record)
    }

    fn emit_with_seq(&self, record: TraceRecord, seq: u64) -> impl Future<Output = ()> + Send {
        (**self).emit_with_seq(record, seq)
    }

    fn send_clock(&self) -> impl Future<Output = u64> + Send {
        (**self).send_clock()
    }

    fn observe_clock(&self, remote: u64) -> impl Future<Output = ()> + Send {
        (**self).observe_clock(remote)
    }

    fn finish(&self) -> impl Future<Output = Result<(), TraceError>> + Send {
        (**self).finish()
    }
}

/// Names one traced test run. The file sink writes `<model>/<test>-<seed>.ndjson`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceRun {
    test: String,
    seed: u64,
}

impl TraceRun {
    /// # Errors
    /// Returns [`TraceError::InvalidName`] unless `test` is non-empty ASCII
    /// letters, digits, `_` and `-`.
    pub fn new(test: &str, seed: u64) -> Result<Self, TraceError> {
        let valid = !test.is_empty()
            && test
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if !valid {
            return Err(TraceError::InvalidName {
                field: "test",
                value: test.to_owned(),
            });
        }
        Ok(Self {
            test: test.to_owned(),
            seed,
        })
    }

    /// `<test>-<seed>`, the stem of every file this run writes.
    #[must_use]
    pub fn process(&self) -> String {
        format!("{}-{}", self.test, self.seed)
    }

    #[must_use]
    pub fn file_path(&self, dir: &Path, model: &str) -> PathBuf {
        dir.join(model)
            .join(format!("{}-{}.ndjson", self.test, self.seed))
    }
}

/// Drops every event.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopTraceSink;

impl TraceSink for NoopTraceSink {
    async fn emit(&self, _record: TraceRecord) {}

    async fn emit_with_seq(&self, _record: TraceRecord, _seq: u64) {}

    async fn send_clock(&self) -> u64 {
        0
    }

    async fn observe_clock(&self, _remote: u64) {}

    async fn finish(&self) -> Result<(), TraceError> {
        Ok(())
    }
}

/// Writes one NDJSON file per model under a directory. Writes are small and
/// synchronous; the sink is meant for tests, never for production code paths.
///
/// `emit` numbers a file's lines 1, 2, 3 until the first `emit_with_seq`.
/// After that, a local event repeats the last shared `seq` written to the
/// file, so a merge that sorts by `(seq, clock)` keeps it right after the
/// database event this process saw last.
#[derive(Debug)]
pub struct NdjsonFileSink {
    dir: PathBuf,
    run: TraceRun,
    state: Mutex<FileSinkState>,
    reported: AtomicBool,
}

#[derive(Debug, Default)]
struct FileSinkState {
    clock: LamportClock,
    files: HashMap<String, OpenTrace>,
    error: Option<TraceError>,
}

#[derive(Debug)]
struct OpenTrace {
    file: File,
    seq: SeqCounter,
    /// The last caller-supplied `seq` written to this file.
    shared: Option<u64>,
}

/// Where a line's `seq` comes from.
#[derive(Clone, Copy, Debug)]
enum SeqSource {
    /// Local event: the file's counter, or the last shared `seq` once one was written.
    Local,
    /// Taken by the caller from a source all processes share.
    Shared(u64),
}

impl NdjsonFileSink {
    #[must_use]
    pub fn new(dir: &Path, run: TraceRun) -> Self {
        Self {
            dir: dir.to_path_buf(),
            run,
            state: Mutex::new(FileSinkState::default()),
            reported: AtomicBool::new(false),
        }
    }

    fn lock(&self) -> Result<MutexGuard<'_, FileSinkState>, TraceError> {
        self.state.lock().map_err(|_| TraceError::Poisoned)
    }

    fn write(
        &self,
        state: &mut FileSinkState,
        record: &TraceRecord,
        source: SeqSource,
    ) -> Result<(), TraceError> {
        check_model(record)?;
        let clock = state.clock.tick()?;
        let trace = match state.files.entry(record.model.clone()) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => entry.insert(OpenTrace {
                file: create(&self.run.file_path(&self.dir, &record.model))?,
                seq: SeqCounter::new(),
                shared: None,
            }),
        };
        let seq = match (source, trace.shared) {
            (SeqSource::Shared(seq), _) => {
                trace.shared = Some(seq);
                seq
            }
            (SeqSource::Local, Some(last)) => last,
            (SeqSource::Local, None) => trace.seq.next_seq()?,
        };
        let mut line = encode_line(seq, clock, record)?;
        line.push('\n');
        trace
            .file
            .write_all(line.as_bytes())
            .map_err(|source| io_error(&self.run.file_path(&self.dir, &record.model), source))
    }

    /// Encodes a line with a caller-supplied `seq` and this process's next
    /// Lamport clock without writing it, for a caller that stores the line
    /// with the change it describes, such as in the same database transaction.
    ///
    /// # Errors
    /// [`TraceError::InvalidName`] for an invalid model name, and the clock and
    /// encoding errors of [`encode_line`].
    pub fn encode_with_seq(&self, record: &TraceRecord, seq: u64) -> Result<String, TraceError> {
        check_model(record)?;
        let clock = self.lock()?.clock.tick()?;
        encode_line(seq, clock, record)
    }

    #[must_use]
    pub const fn run(&self) -> &TraceRun {
        &self.run
    }

    /// The lock for a caller that cannot return the error.
    fn lock_or_report(&self) -> Option<MutexGuard<'_, FileSinkState>> {
        self.lock().inspect_err(|error| self.report(error)).ok()
    }

    fn record_error(&self, state: &mut FileSinkState, error: TraceError) {
        self.report(&error);
        if state.error.is_none() {
            state.error = Some(error);
        }
    }

    /// Writes the first error to stderr, in every build that has a file sink.
    fn report(&self, error: &TraceError) {
        if !self.reported.swap(true, Ordering::Relaxed) {
            write_lost_events(error);
        }
    }
}

fn check_model(record: &TraceRecord) -> Result<(), TraceError> {
    if is_name(&record.model) {
        return Ok(());
    }
    Err(TraceError::InvalidName {
        field: "model",
        value: record.model.clone(),
    })
}

fn create(path: &Path) -> Result<File, TraceError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|source| io_error(parent, source))?;
    }
    File::create(path).map_err(|source| io_error(path, source))
}

fn io_error(path: &Path, source: std::io::Error) -> TraceError {
    TraceError::Io {
        path: path.display().to_string(),
        source,
    }
}

impl NdjsonFileSink {
    fn emit_from(&self, record: &TraceRecord, source: SeqSource) {
        let Some(mut state) = self.lock_or_report() else {
            return;
        };
        if state.error.is_some() {
            return;
        }
        if let Err(error) = self.write(&mut state, record, source) {
            self.record_error(&mut state, error);
        }
    }
}

impl TraceSink for NdjsonFileSink {
    async fn emit(&self, record: TraceRecord) {
        self.emit_from(&record, SeqSource::Local);
    }

    async fn emit_with_seq(&self, record: TraceRecord, seq: u64) {
        self.emit_from(&record, SeqSource::Shared(seq));
    }

    async fn send_clock(&self) -> u64 {
        let Some(mut state) = self.lock_or_report() else {
            return 0;
        };
        match state.clock.tick() {
            Ok(time) => time,
            Err(error) => {
                let time = state.clock.now();
                self.record_error(&mut state, error);
                time
            }
        }
    }

    async fn observe_clock(&self, remote: u64) {
        let Some(mut state) = self.lock_or_report() else {
            return;
        };
        if let Err(error) = state.clock.observe(remote) {
            self.record_error(&mut state, error);
        }
    }

    async fn finish(&self) -> Result<(), TraceError> {
        let mut state = self.lock()?;
        state.error.take().map_or(Ok(()), Err)
    }
}

/// The sink a test picked at runtime. The default drops every event.
#[derive(Debug)]
pub enum SelectedTraceSink {
    Noop(NoopTraceSink),
    File(NdjsonFileSink),
}

impl Default for SelectedTraceSink {
    fn default() -> Self {
        Self::Noop(NoopTraceSink)
    }
}

impl SelectedTraceSink {
    /// A file sink under `BAUKIT_TRACE_DIR` when it is set and not empty, else a no-op sink.
    #[must_use]
    pub fn from_env(run: TraceRun) -> Self {
        Self::from_dir(std::env::var_os(TRACE_DIR_ENV).as_deref(), run)
    }

    /// A file sink under `dir` when it is given and not empty, else a no-op sink.
    #[must_use]
    pub fn from_dir(dir: Option<&OsStr>, run: TraceRun) -> Self {
        match dir {
            Some(dir) if !dir.is_empty() => Self::File(NdjsonFileSink::new(Path::new(dir), run)),
            _ => Self::Noop(NoopTraceSink),
        }
    }

    /// [`NdjsonFileSink::encode_with_seq`]; `None` for the no-op sink.
    ///
    /// # Errors
    /// As [`NdjsonFileSink::encode_with_seq`].
    pub fn encode_with_seq(
        &self,
        record: &TraceRecord,
        seq: u64,
    ) -> Result<Option<String>, TraceError> {
        match self {
            Self::Noop(_) => Ok(None),
            Self::File(sink) => sink.encode_with_seq(record, seq).map(Some),
        }
    }

    /// The run name of the file sink; `None` for the no-op sink.
    #[must_use]
    pub fn process(&self) -> Option<String> {
        match self {
            Self::Noop(_) => None,
            Self::File(sink) => Some(sink.run().process()),
        }
    }
}

impl TraceSink for SelectedTraceSink {
    async fn emit(&self, record: TraceRecord) {
        match self {
            Self::Noop(sink) => sink.emit(record).await,
            Self::File(sink) => sink.emit(record).await,
        }
    }

    async fn emit_with_seq(&self, record: TraceRecord, seq: u64) {
        match self {
            Self::Noop(sink) => sink.emit_with_seq(record, seq).await,
            Self::File(sink) => sink.emit_with_seq(record, seq).await,
        }
    }

    async fn send_clock(&self) -> u64 {
        match self {
            Self::Noop(sink) => sink.send_clock().await,
            Self::File(sink) => sink.send_clock().await,
        }
    }

    async fn observe_clock(&self, remote: u64) {
        match self {
            Self::Noop(sink) => sink.observe_clock(remote).await,
            Self::File(sink) => sink.observe_clock(remote).await,
        }
    }

    async fn finish(&self) -> Result<(), TraceError> {
        match self {
            Self::Noop(sink) => sink.finish().await,
            Self::File(sink) => sink.finish().await,
        }
    }
}
