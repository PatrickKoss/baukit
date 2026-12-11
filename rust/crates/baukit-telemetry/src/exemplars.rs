//! Histogram exemplars that carry the sampled `trace_id` of the recording span.
//!
//! The Prometheus exporter has no exemplar support, so [`ExemplarRecorder`] wraps it and keeps the
//! latest exemplar per histogram bucket in an [`ExemplarStore`]. [`ExemplarStore::render_openmetrics`]
//! turns the exporter's text into OpenMetrics and appends each bucket's exemplar.

use baukit_core::clock::{Clock as _, SystemClock};
use std::{
    borrow::Cow,
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError, RwLock},
    time::Duration,
};

use metrics::{
    Counter, Gauge, Histogram, HistogramFn, Key, KeyName, Metadata, Recorder, SharedString, Unit,
};
use opentelemetry::trace::TraceContextExt as _;
use tracing_opentelemetry::OpenTelemetrySpanExt as _;

/// Content type of [`ExemplarStore::render_openmetrics`] output.
pub const OPENMETRICS_CONTENT_TYPE: &str =
    "application/openmetrics-text; version=1.0.0; charset=utf-8";

const BUCKET_SUFFIX: &str = "_bucket";
const TOTAL_SUFFIX: &str = "_total";
const INF: &str = "+Inf";

type Labels = Vec<(String, String)>;
type SeriesMap = HashMap<(String, Labels), Arc<Series>>;

#[derive(Clone, Debug)]
struct Exemplar {
    trace_id: String,
    value: f64,
    timestamp: f64,
}

struct Series {
    bounds: &'static [f64],
    buckets: Mutex<Vec<Option<Exemplar>>>,
}

impl Series {
    fn new(bounds: &'static [f64]) -> Self {
        Self {
            bounds,
            buckets: Mutex::new(vec![None; bounds.len() + 1]),
        }
    }

    fn store(&self, value: f64, trace_id: String) {
        let index = self
            .bounds
            .iter()
            .position(|bound| value <= *bound)
            .unwrap_or(self.bounds.len());
        let timestamp = Duration::try_from(SystemClock.now().as_duration())
            .map_or(0.0, |elapsed| elapsed.as_secs_f64());
        let mut buckets = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(slot) = buckets.get_mut(index) {
            *slot = Some(Exemplar {
                trace_id,
                value,
                timestamp,
            });
        }
    }

    fn exemplar_for(&self, le: &str) -> Option<Exemplar> {
        let index = if le == INF {
            self.bounds.len()
        } else {
            let le = le.parse::<f64>().ok()?;
            self.bounds.iter().position(|bound| *bound == le)?
        };
        let buckets = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
        buckets.get(index).cloned().flatten()
    }
}

/// The latest exemplar per bucket of every histogram with known bucket bounds.
#[derive(Clone)]
pub struct ExemplarStore {
    bounds: Arc<HashMap<String, &'static [f64]>>,
    series: Arc<RwLock<SeriesMap>>,
}

impl ExemplarStore {
    /// Tracks the histograms in `histograms`, given as metric name and bucket bounds.
    #[must_use]
    pub fn new(histograms: &[(&str, &'static [f64])]) -> Self {
        Self {
            bounds: Arc::new(
                histograms
                    .iter()
                    .map(|(name, bounds)| ((*name).to_owned(), *bounds))
                    .collect(),
            ),
            series: Arc::default(),
        }
    }

    fn series_for(&self, key: &Key) -> Option<Arc<Series>> {
        let bounds = self.bounds.get(key.name())?;
        let id = (key.name().to_owned(), sorted_labels(key));
        if let Some(existing) = self
            .series
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&id)
        {
            return Some(Arc::clone(existing));
        }
        let mut series = self.series.write().unwrap_or_else(PoisonError::into_inner);
        Some(Arc::clone(
            series
                .entry(id)
                .or_insert_with(|| Arc::new(Series::new(bounds))),
        ))
    }

    fn exemplar(&self, histogram: &str, labels: &Labels, le: &str) -> Option<Exemplar> {
        let series = self.series.read().unwrap_or_else(PoisonError::into_inner);
        series
            .get(&(histogram.to_owned(), labels.clone()))?
            .exemplar_for(le)
    }

    /// Converts Prometheus text exposition into OpenMetrics with bucket exemplars.
    ///
    /// Counter families drop their `_total` suffix in metadata lines, counters without it become
    /// `unknown`, blank lines go, and the output ends with `# EOF`.
    #[must_use]
    pub fn render_openmetrics(&self, prometheus_text: &str) -> String {
        let counters: Vec<&str> = prometheus_text
            .lines()
            .filter_map(|line| line.strip_prefix("# TYPE "))
            .filter_map(|rest| rest.strip_suffix(" counter"))
            .collect();
        let mut output = String::with_capacity(prometheus_text.len());
        for line in prometheus_text
            .lines()
            .filter(|line| !line.trim().is_empty())
        {
            output.push_str(&self.openmetrics_line(line, &counters));
            output.push('\n');
        }
        output.push_str("# EOF\n");
        output
    }

    fn openmetrics_line(&self, line: &str, counters: &[&str]) -> String {
        if let Some(rest) = line.strip_prefix("# TYPE ") {
            return metadata_line("# TYPE ", rest, counters, true);
        }
        if let Some(rest) = line.strip_prefix("# HELP ") {
            return metadata_line("# HELP ", rest, counters, false);
        }
        if line.starts_with('#') {
            return line.to_owned();
        }
        match self.bucket_exemplar(line) {
            Some(exemplar) => format!(
                "{line} # {{trace_id=\"{}\"}} {} {:.3}",
                exemplar.trace_id, exemplar.value, exemplar.timestamp
            ),
            None => line.to_owned(),
        }
    }

    fn bucket_exemplar(&self, line: &str) -> Option<Exemplar> {
        let (name, labels) = parse_sample(line)?;
        let histogram = name.strip_suffix(BUCKET_SUFFIX)?;
        if !self.bounds.contains_key(histogram) {
            return None;
        }
        let mut le = None;
        let mut series_labels = Vec::with_capacity(labels.len());
        for (label, value) in labels {
            if label == "le" {
                le = Some(value);
            } else {
                series_labels.push((label, value));
            }
        }
        series_labels.sort();
        self.exemplar(histogram, &series_labels, &le?)
    }
}

fn metadata_line(prefix: &str, rest: &str, counters: &[&str], is_type: bool) -> String {
    let (name, tail) = rest.split_once(' ').unwrap_or((rest, ""));
    let tail = if is_type {
        Cow::Borrowed(tail)
    } else {
        escape_help_quotes(tail)
    };
    if !counters.contains(&name) {
        return format!("{prefix}{name} {tail}");
    }
    match name.strip_suffix(TOTAL_SUFFIX) {
        Some(family) => format!("{prefix}{family} {tail}"),
        None if is_type => format!("{prefix}{name} unknown"),
        None => format!("{prefix}{name} {tail}"),
    }
}

/// Prometheus text already escapes `\` and line feeds in HELP; OpenMetrics also escapes `"`.
fn escape_help_quotes(help: &str) -> Cow<'_, str> {
    if help.contains('"') {
        Cow::Owned(help.replace('"', "\\\""))
    } else {
        Cow::Borrowed(help)
    }
}

fn sorted_labels(key: &Key) -> Labels {
    let mut labels: Labels = key
        .labels()
        .map(|label| (label.key().to_owned(), label.value().to_owned()))
        .collect();
    labels.sort();
    labels
}

fn parse_sample(line: &str) -> Option<(&str, Labels)> {
    let (name, rest) = line.split_once('{')?;
    let mut labels = Vec::new();
    let mut chars = rest.chars();
    loop {
        let mut label = String::new();
        loop {
            match chars.next()? {
                '}' if label.is_empty() => return Some((name, labels)),
                '=' => break,
                character => label.push(character),
            }
        }
        if chars.next()? != '"' {
            return None;
        }
        let mut value = String::new();
        loop {
            match chars.next()? {
                '"' => break,
                '\\' => value.push(match chars.next()? {
                    'n' => '\n',
                    escaped => escaped,
                }),
                character => value.push(character),
            }
        }
        labels.push((label.trim_start_matches(',').to_owned(), value));
        if let Some('}') = chars.clone().next() {
            return Some((name, labels));
        }
    }
}

fn sampled_trace_id() -> Option<String> {
    let context = tracing::Span::current().context();
    let span = context.span();
    let span_context = span.span_context();
    (span_context.is_valid() && span_context.is_sampled())
        .then(|| span_context.trace_id().to_string())
}

struct ExemplarHistogram {
    inner: Histogram,
    series: Arc<Series>,
}

impl HistogramFn for ExemplarHistogram {
    fn record(&self, value: f64) {
        self.inner.record(value);
        if let Some(trace_id) = sampled_trace_id() {
            self.series.store(value, trace_id);
        }
    }
}

/// A [`Recorder`] that forwards to `inner` and keeps exemplars for tracked histograms.
pub struct ExemplarRecorder<R> {
    inner: R,
    store: ExemplarStore,
}

impl<R> ExemplarRecorder<R> {
    /// Wraps `inner`, writing exemplars into `store`.
    pub const fn new(inner: R, store: ExemplarStore) -> Self {
        Self { inner, store }
    }
}

impl<R: Recorder> Recorder for ExemplarRecorder<R> {
    fn describe_counter(&self, key: KeyName, unit: Option<Unit>, description: SharedString) {
        self.inner.describe_counter(key, unit, description);
    }

    fn describe_gauge(&self, key: KeyName, unit: Option<Unit>, description: SharedString) {
        self.inner.describe_gauge(key, unit, description);
    }

    fn describe_histogram(&self, key: KeyName, unit: Option<Unit>, description: SharedString) {
        self.inner.describe_histogram(key, unit, description);
    }

    fn register_counter(&self, key: &Key, metadata: &Metadata<'_>) -> Counter {
        self.inner.register_counter(key, metadata)
    }

    fn register_gauge(&self, key: &Key, metadata: &Metadata<'_>) -> Gauge {
        self.inner.register_gauge(key, metadata)
    }

    fn register_histogram(&self, key: &Key, metadata: &Metadata<'_>) -> Histogram {
        let inner = self.inner.register_histogram(key, metadata);
        match self.store.series_for(key) {
            Some(series) => Histogram::from_arc(Arc::new(ExemplarHistogram { inner, series })),
            None => inner,
        }
    }
}

#[cfg(test)]
mod tests;
