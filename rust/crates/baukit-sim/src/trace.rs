use std::{
    fs,
    path::{Path, PathBuf},
};

use baukit_trace::{TextFault, TraceError, TraceRecord, TraceRun, encode_line};

/// The NDJSON trace of one seed, held in memory.
///
/// Every line is a schema v1 trace event (`models/README.md`). `seq` counts the lines from 1 and
/// `clock` equals it, so the bytes depend only on what the simulation recorded.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SimTrace {
    model: Option<String>,
    lines: Vec<String>,
}

impl SimTrace {
    /// An empty trace.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends one event.
    ///
    /// # Errors
    /// Returns [`TraceError`] for a name or key `encode_line` refuses, or for a record whose
    /// model differs from the first one.
    pub fn record(&mut self, record: &TraceRecord) -> Result<(), TraceError> {
        if let Some(model) = &self.model
            && model != &record.model
        {
            return Err(TraceError::InvalidName {
                field: "model",
                fault: TextFault::Differs,
            });
        }
        let seq = u64::try_from(self.lines.len())
            .unwrap_or(u64::MAX)
            .saturating_add(1);
        self.lines.push(encode_line(seq, seq, record)?);
        self.model.get_or_insert_with(|| record.model.clone());
        Ok(())
    }

    /// The model every line names, once a line was recorded.
    #[must_use]
    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    /// Number of lines.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.lines.len()
    }

    /// Whether nothing was recorded.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// The NDJSON bytes, one line per event, each ending in a newline.
    #[must_use]
    pub fn to_ndjson(&self) -> String {
        self.lines.iter().map(|line| format!("{line}\n")).collect()
    }

    /// Writes the trace to `<dir>/<model>/<test>-<seed>.ndjson`, where `models/trace-check.sh`
    /// checks it against `models/<model>`. An empty trace writes nothing and returns `None`.
    ///
    /// # Errors
    /// Returns [`TraceError`] for an invalid test name or a failed write.
    pub fn write_to(
        &self,
        dir: &Path,
        test: &str,
        seed: u64,
    ) -> Result<Option<PathBuf>, TraceError> {
        let Some(model) = &self.model else {
            return Ok(None);
        };
        let path = TraceRun::new(test, seed)?.file_path(dir, model);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| io_error(parent, source))?;
        }
        fs::write(&path, self.to_ndjson()).map_err(|source| io_error(&path, source))?;
        Ok(Some(path))
    }
}

fn io_error(path: &Path, source: std::io::Error) -> TraceError {
    TraceError::Io {
        path: path.display().to_string(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claim(attempt: u32) -> TraceRecord {
        TraceRecord::new("JobLease", "w1/s1", "Claim")
            .arg("attempt", attempt)
            .state("status", "running")
    }

    #[test]
    fn lines_count_from_one_and_end_in_newlines() {
        let mut trace = SimTrace::new();
        assert!(trace.record(&claim(1)).is_ok());
        assert!(trace.record(&claim(2)).is_ok());
        assert_eq!(
            trace.to_ndjson(),
            "{\"v\":1,\"model\":\"JobLease\",\"seq\":1,\"clock\":1,\"node\":\"w1/s1\",\"event\":\"Claim\",\"args\":{\"attempt\":1},\"state\":{\"status\":\"running\"}}\n\
             {\"v\":1,\"model\":\"JobLease\",\"seq\":2,\"clock\":2,\"node\":\"w1/s1\",\"event\":\"Claim\",\"args\":{\"attempt\":2},\"state\":{\"status\":\"running\"}}\n"
        );
    }

    #[test]
    fn one_trace_holds_one_model() {
        let mut trace = SimTrace::new();
        assert!(trace.record(&claim(1)).is_ok());
        let other = TraceRecord::new("SyncPull", "client", "Begin");
        assert!(matches!(
            trace.record(&other),
            Err(TraceError::InvalidName {
                field: "model",
                fault: TextFault::Differs,
            })
        ));
        assert_eq!(trace.len(), 1);
    }

    #[test]
    fn the_file_lands_under_the_model_directory() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let mut trace = SimTrace::new();
        trace.record(&claim(1))?;
        let path = trace.write_to(dir.path(), "job_lease", 7)?;
        let expected = dir.path().join("JobLease").join("job_lease-7.ndjson");
        assert_eq!(path.as_deref(), Some(expected.as_path()));
        assert_eq!(fs::read_to_string(&expected)?, trace.to_ndjson());
        Ok(())
    }
}
