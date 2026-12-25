use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use anyhow::Result;

use super::{
    super::{relative, walk},
    has_extension,
    promql::{CATALOG_HISTOGRAMS, CATALOG_METRICS, is_metric_name},
    tokens::{self, BucketCall, MetricCall, MetricName},
};

const HISTOGRAM_MARKER: &str = "histogram";
const COUNTER_SUFFIX: &str = "_total";
const SOURCE_EXTENSIONS: &[&str] = &["rs"];
const TEST_DIRECTORIES: &[&str] = &["tests", "benches", "examples"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MetricKind {
    Counter,
    Gauge,
    Histogram,
}

/// A metric a product emits, with where it was first seen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmittedMetric {
    pub kind: MetricKind,
    pub path: String,
    pub line: usize,
}

/// A place in the sources whose metric name the scan could not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceProblem {
    pub path: String,
    pub line: usize,
    pub message: String,
}

#[derive(Debug, Default)]
pub struct SourceScan {
    pub metrics: BTreeMap<String, EmittedMetric>,
    /// Metrics that a `.histogram_buckets(..)` call gives buckets.
    pub bucketed: BTreeSet<String>,
    pub problems: Vec<SourceProblem>,
}

impl SourceScan {
    /// Emitted histograms without buckets, which Prometheus sees as summaries. Baukit gives its
    /// catalog histograms buckets itself.
    pub fn unbucketed_histograms(&self) -> BTreeSet<&str> {
        self.metrics
            .iter()
            .filter(|(_, metric)| metric.kind == MetricKind::Histogram)
            .map(|(name, _)| name.as_str())
            .filter(|name| !self.bucketed.contains(*name) && !CATALOG_HISTOGRAMS.contains(name))
            .collect()
    }
}

/// Metrics that the production Rust files under `directories` emit.
pub fn scan_directories(root: &Path, directories: &[impl AsRef<Path>]) -> Result<SourceScan> {
    let mut scanner = MetricScanner::default();
    for directory in directories {
        let files = walk::files_under(root, directory.as_ref(), |path| {
            has_extension(path, SOURCE_EXTENSIONS)
        })?;
        for file in files {
            let display = relative(root, &file);
            if is_test_file(&display) {
                continue;
            }
            if let Some(text) = walk::read_text(&file)? {
                scanner.add(&display, &text);
            }
        }
    }
    Ok(scanner.finish())
}

/// Collects `counter!`, `gauge!` and `histogram!` calls (and their `describe_` forms) and the
/// string constants that may name their metrics.
#[derive(Default)]
struct MetricScanner {
    calls: Vec<(String, MetricCall)>,
    buckets: Vec<(String, BucketCall)>,
    /// Values of each constant name, per file.
    constants: BTreeMap<String, BTreeMap<String, BTreeSet<String>>>,
    problems: Vec<SourceProblem>,
}

impl MetricScanner {
    fn add(&mut self, path: &str, text: &str) {
        let source = match tokens::read(text) {
            Ok(source) => source,
            Err(error) => {
                self.problems.push(SourceProblem {
                    path: path.to_owned(),
                    line: error.span().start().line,
                    message: format!("cannot read metrics from this file: {error}"),
                });
                return;
            }
        };
        for (name, value) in source.constants {
            self.constants
                .entry(name)
                .or_default()
                .entry(path.to_owned())
                .or_default()
                .insert(value);
        }
        self.calls
            .extend(source.calls.into_iter().map(|call| (path.to_owned(), call)));
        self.buckets.extend(
            source
                .buckets
                .into_iter()
                .map(|call| (path.to_owned(), call)),
        );
    }

    fn finish(mut self) -> SourceScan {
        let mut metrics = BTreeMap::new();
        for (path, call) in std::mem::take(&mut self.calls) {
            match self.resolve(&path, &call.name) {
                Ok(name) => {
                    metrics.entry(name).or_insert(EmittedMetric {
                        kind: call.kind,
                        path,
                        line: call.line,
                    });
                }
                Err(message) => self.problems.push(SourceProblem {
                    path,
                    line: call.line,
                    message,
                }),
            }
        }
        let mut bucketed = BTreeSet::new();
        for (path, call) in std::mem::take(&mut self.buckets) {
            match self.resolve(&path, &call.name) {
                Ok(name) => {
                    bucketed.insert(name);
                }
                Err(message) => self.problems.push(SourceProblem {
                    path,
                    line: call.line,
                    message,
                }),
            }
        }
        SourceScan {
            metrics,
            bucketed,
            problems: self.problems,
        }
    }

    /// A constant of the same file wins; otherwise all files must agree on its value.
    fn resolve(&self, path: &str, name: &MetricName) -> std::result::Result<String, String> {
        let constant = match name {
            MetricName::Literal(name) => return Ok(name.clone()),
            MetricName::Constant(constant) => constant,
            MetricName::Dynamic(expression) => {
                return Err(format!(
                    "cannot resolve metric name `{expression}`; use a string literal or a constant"
                ));
            }
        };
        let files = self.constants.get(constant);
        let values: BTreeSet<&String> = match files.and_then(|files| files.get(path)) {
            Some(local) => local.iter().collect(),
            None => files
                .into_iter()
                .flat_map(BTreeMap::values)
                .flatten()
                .collect(),
        };
        let mut values = values.into_iter();
        match (values.next(), values.next()) {
            (Some(value), None) => Ok(value.clone()),
            (Some(_), Some(_)) => Err(format!(
                "cannot resolve metric name `{constant}`; several constants have this name"
            )),
            (None, _) => Err(format!(
                "cannot resolve metric name `{constant}`; no string constant in the sources has this name"
            )),
        }
    }
}

/// Whether a Rust file holds only tests, by the usual file and directory names.
pub fn is_test_file(relative_path: &str) -> bool {
    let mut components = relative_path.split('/');
    let file = components.next_back().unwrap_or_default();
    components.any(|directory| TEST_DIRECTORIES.contains(&directory))
        || file == "tests.rs"
        || file.ends_with("_tests.rs")
        || file.ends_with("_test.rs")
}

/// Naming problems of a product metric; catalog metrics are baukit's and pass.
pub fn naming_problems(name: &str, kind: MetricKind, prefix: Option<&str>) -> Vec<String> {
    if CATALOG_METRICS.contains(&name) {
        return Vec::new();
    }
    let mut problems = Vec::new();
    if let Some(prefix) = prefix
        && !name.starts_with(prefix)
    {
        problems.push(format!(
            "product metric `{name}` must start with `{prefix}`"
        ));
    }
    match kind {
        MetricKind::Counter if !name.ends_with(COUNTER_SUFFIX) => {
            problems.push(format!("counter `{name}` must end with `{COUNTER_SUFFIX}`"));
        }
        MetricKind::Gauge if name.ends_with(COUNTER_SUFFIX) => {
            problems.push(format!(
                "gauge `{name}` must not end with `{COUNTER_SUFFIX}`"
            ));
        }
        MetricKind::Histogram if name.ends_with(COUNTER_SUFFIX) => {
            problems.push(format!(
                "histogram `{name}` must not end with `{COUNTER_SUFFIX}`"
            ));
        }
        _ => {}
    }
    if name.contains("http_requests_duration_seconds") {
        problems.push(format!(
            "`{name}` uses the forbidden plural HTTP duration name"
        ));
    }
    problems
}

/// A product metric list in check-metric-names.py's `--allowlist` format.
#[derive(Debug, Default)]
pub struct MetricList {
    pub names: Vec<String>,
    /// `(line, name)` of the names marked as histograms.
    pub histograms: Vec<(usize, String)>,
    /// `(line, message)` for lines the Python linter rejects as a configuration error.
    pub problems: Vec<(usize, String)>,
}

pub fn parse_metric_list(text: &str) -> MetricList {
    let mut list = MetricList::default();
    for (index, line) in text.lines().enumerate() {
        let line_number = index + 1;
        let content = line.split_once('#').map_or(line, |(content, _)| content);
        let fields: Vec<&str> = content.split_whitespace().collect();
        let Some((name, kind)) = fields.split_first() else {
            continue;
        };
        if !is_metric_name(name) {
            list.problems
                .push((line_number, format!("invalid metric name '{name}'")));
            continue;
        }
        if !matches!(kind, [] | [HISTOGRAM_MARKER]) {
            list.problems.push((
                line_number,
                format!("expected a metric name and optional '{HISTOGRAM_MARKER}'"),
            ));
            continue;
        }
        if list.names.iter().any(|known| known == name) {
            list.problems
                .push((line_number, format!("duplicate metric name '{name}'")));
            continue;
        }
        list.names.push((*name).to_owned());
        if !kind.is_empty() {
            list.histograms.push((line_number, (*name).to_owned()));
        }
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;

    fn scan(files: &[(&str, &str)]) -> SourceScan {
        let mut scanner = MetricScanner::default();
        for (path, text) in files {
            scanner.add(path, text);
        }
        scanner.finish()
    }

    fn names(scan: &SourceScan) -> Vec<&str> {
        scan.metrics.keys().map(String::as_str).collect()
    }

    #[test]
    fn scanner_finds_multiline_macro_calls() {
        let source = "fn f() {\n    metrics::counter!(\n        \"shop_orders_total\",\n    ).increment(1);\n    describe_histogram!(\"shop_latency_seconds\", \"x\");\n    gauge!(target: \"t\", level: L, \"shop_open\", \"a\" => b);\n}\n";
        let scan = scan(&[("src/lib.rs", source)]);
        let found: Vec<(&str, MetricKind, usize)> = scan
            .metrics
            .iter()
            .map(|(name, metric)| (name.as_str(), metric.kind, metric.line))
            .collect();
        assert_eq!(
            found,
            vec![
                ("shop_latency_seconds", MetricKind::Histogram, 5),
                ("shop_open", MetricKind::Gauge, 6),
                ("shop_orders_total", MetricKind::Counter, 2),
            ]
        );
        assert_eq!(scan.problems, vec![]);
    }

    #[test]
    fn scanner_skips_comments_and_tests_but_reads_what_follows_them() {
        let source = "// counter!(\"commented_total\")\n#[cfg(test)]\nmod fixtures;\n#[cfg(test)]\n#[allow(x)]\nmod tests { fn t() { counter!(\"test_total\"); } }\nfn f() { let s = r#\"counter!(\"quoted_total\")\"#; counter!(\"live_total\"); }\n#[cfg(not(test))]\nfn g() { counter!(\"release_total\"); }\n";
        assert_eq!(
            names(&scan(&[("src/lib.rs", source)])),
            vec!["live_total", "release_total"]
        );
        assert!(is_test_file("backend/tests/a.rs"));
        assert!(is_test_file("src/foo_tests.rs"));
        assert!(!is_test_file("src/testsuite.rs"));
    }

    #[test]
    fn scanner_resolves_constants_in_the_file_and_across_files() {
        let scan = scan(&[
            (
                "a.rs",
                "pub const ORDERS: &str = \"shop_orders_total\";\nconst LOCAL: &'static str = \"shop_a_total\";\nfn f() { counter!(LOCAL); }",
            ),
            (
                "b.rs",
                "const LOCAL: &str = \"shop_b_total\";\nfn f() { counter!(LOCAL); counter!(crate::a::ORDERS, \"k\" => v); }",
            ),
        ]);
        assert_eq!(
            names(&scan),
            vec!["shop_a_total", "shop_b_total", "shop_orders_total"]
        );
        assert_eq!(scan.problems, vec![]);
    }

    #[test]
    fn scanner_tells_histograms_with_buckets_from_those_without() {
        let scan = scan(&[
            (
                "metrics.rs",
                "pub const LATENCY: &str = \"shop_latency_seconds\";\nfn f() { histogram!(LATENCY); histogram!(\"shop_basket_items\"); histogram!(\"http_request_duration_seconds\"); gauge!(\"shop_open\"); }",
            ),
            (
                "main.rs",
                "fn main() { TelemetryBuilder::new(id).histogram_buckets(metrics::LATENCY, &[0.5, 2.0]).init(); }",
            ),
            (
                "dynamic.rs",
                "fn f(name: &'static str) {\n b.histogram_buckets(name, BOUNDS);\n}",
            ),
        ]);
        assert_eq!(
            scan.unbucketed_histograms(),
            BTreeSet::from(["shop_basket_items"])
        );
        let problems: Vec<(&str, usize)> = scan
            .problems
            .iter()
            .map(|problem| (problem.path.as_str(), problem.line))
            .collect();
        assert_eq!(problems, vec![("dynamic.rs", 2)]);
    }

    #[test]
    fn scanner_reports_names_it_cannot_resolve() {
        let scan = scan(&[
            ("a.rs", "const TWICE: &str = \"a_total\";"),
            ("b.rs", "const TWICE: &str = \"b_total\";"),
            (
                "c.rs",
                "fn f(name: &str) {\n counter!(name);\n counter!(format!(\"{name}_total\"));\n counter!(TWICE);\n}",
            ),
            ("d.rs", "fn f() { ("),
        ]);
        let found: Vec<(&str, usize)> = scan
            .problems
            .iter()
            .map(|problem| (problem.path.as_str(), problem.line))
            .collect();
        assert_eq!(
            found,
            vec![("d.rs", 1), ("c.rs", 2), ("c.rs", 3), ("c.rs", 4)]
        );
        assert!(scan.metrics.is_empty());
    }

    #[test]
    fn baukits_crates_emit_exactly_the_catalog() -> Result<()> {
        let repository = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .context("cli has a parent directory")?;
        let scan = scan_directories(repository, &[repository.join("rust/crates")])?;
        assert_eq!(scan.problems, vec![]);
        let catalog: BTreeSet<&str> = CATALOG_METRICS.iter().copied().collect();
        assert_eq!(names(&scan).into_iter().collect::<BTreeSet<_>>(), catalog);
        Ok(())
    }

    #[test]
    fn naming_follows_the_prometheus_conventions() {
        assert!(
            naming_problems("shop_orders_total", MetricKind::Counter, Some("shop_")).is_empty()
        );
        assert!(
            naming_problems("http_requests_total", MetricKind::Counter, Some("shop_")).is_empty()
        );
        assert_eq!(
            naming_problems("orders", MetricKind::Counter, Some("shop_")),
            vec![
                "product metric `orders` must start with `shop_`",
                "counter `orders` must end with `_total`",
            ]
        );
        assert_eq!(
            naming_problems("shop_queue_total", MetricKind::Gauge, None),
            vec!["gauge `shop_queue_total` must not end with `_total`"]
        );
        assert!(naming_problems("shop_batch_size", MetricKind::Histogram, None).is_empty());
        assert_eq!(
            naming_problems("shop_batches_total", MetricKind::Histogram, None),
            vec!["histogram `shop_batches_total` must not end with `_total`"]
        );
    }

    #[test]
    fn metric_list_matches_the_python_allowlist_format() {
        let list = parse_metric_list(
            "# c\nshop_orders_total\nshop_latency_seconds histogram # x\n9bad\nshop_orders_total\nshop_x gauge\n",
        );
        assert_eq!(
            list.names,
            vec!["shop_orders_total", "shop_latency_seconds"]
        );
        assert_eq!(
            list.histograms,
            vec![(3, "shop_latency_seconds".to_owned())]
        );
        assert_eq!(
            list.problems,
            vec![
                (4, "invalid metric name '9bad'".to_owned()),
                (5, "duplicate metric name 'shop_orders_total'".to_owned()),
                (
                    6,
                    "expected a metric name and optional 'histogram'".to_owned()
                ),
            ]
        );
    }
}
