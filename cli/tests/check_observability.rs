use std::{
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};

const PYTHON_FINDINGS_EXIT: i32 = 1;

fn repository_root() -> Result<PathBuf> {
    Ok(Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .context("cli has a parent directory")?
        .to_path_buf())
}

fn copy_tree(source: &Path, target: &Path) -> Result<()> {
    let status = Command::new("cp")
        .arg("-R")
        .arg(format!("{}/.", source.display()))
        .arg(target)
        .status()?;
    ensure!(status.success(), "copying {} failed", source.display());
    Ok(())
}

fn python_problems(root: &Path) -> Result<(i32, Vec<String>)> {
    let allowlist = root.join("product-metrics.txt");
    if allowlist.is_file() {
        python_problems_with(root, &["--allowlist", "product-metrics.txt"])
    } else {
        python_problems_with(root, &[])
    }
}

fn python_problems_with(root: &Path, arguments: &[&str]) -> Result<(i32, Vec<String>)> {
    let script = repository_root()?.join("deploy/observability/lint/check-metric-names.py");
    let mut command = Command::new("python3");
    command
        .arg(script)
        .args(["--observability-root", "."])
        .args(arguments)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .current_dir(root);
    let output = command.output()?;
    let code = output.status.code().context("python3 was killed")?;
    let mut problems: Vec<String> = String::from_utf8(output.stderr)?
        .lines()
        .filter_map(|line| line.strip_prefix("- "))
        .map(str::to_owned)
        .collect();
    problems.sort();
    Ok((code, problems))
}

fn rust_problems(root: &Path) -> Result<(i32, Vec<String>)> {
    let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(["check", "observability", "--root"])
        .arg(root)
        .output()?;
    let code = output.status.code().context("baukit was killed")?;
    let mut problems: Vec<String> = String::from_utf8(output.stdout)?
        .lines()
        .filter_map(|line| line.strip_prefix("observability: "))
        .filter(|line| *line != "ok" && !line.ends_with(" findings") && !line.ends_with(" finding"))
        .map(str::to_owned)
        .collect();
    problems.sort();
    Ok((code, problems))
}

#[test]
fn rust_rule_and_check_metric_names_py_agree_on_the_shared_fixture() -> Result<()> {
    let root = tempfile::tempdir()?;
    copy_tree(
        &repository_root()?.join("cli/tests/fixtures/observability"),
        root.path(),
    )?;
    let (python_code, python) = python_problems(root.path())?;
    let (rust_code, rust) = rust_problems(root.path())?;
    ensure!(
        python_code == PYTHON_FINDINGS_EXIT,
        "python exited {python_code}"
    );
    ensure!(
        rust_code == PYTHON_FINDINGS_EXIT,
        "baukit exited {rust_code}"
    );
    ensure!(
        python.len() >= 10,
        "fixture lost its violations: {python:?}"
    );
    assert_eq!(rust, python);
    Ok(())
}

#[test]
fn rust_rule_and_check_metric_names_py_agree_on_baukits_observability() -> Result<()> {
    let root = tempfile::tempdir()?;
    copy_tree(
        &repository_root()?.join("deploy/observability"),
        root.path(),
    )?;
    std::fs::write(
        root.path().join("baukit-check.toml"),
        "[observability]\ndashboards = [\"dashboards\"]\nrules = [\"alerts\", \"recording-rules\"]\n",
    )?;
    let (python_code, python) = python_problems(root.path())?;
    let (rust_code, rust) = rust_problems(root.path())?;
    assert_eq!((rust_code, rust), (python_code, python));
    ensure!(python_code == 0, "baukit's observability must pass");
    Ok(())
}

#[test]
fn rust_pack_and_check_metric_names_py_no_catalog_agree_on_the_platform_pack() -> Result<()> {
    let root = tempfile::tempdir()?;
    copy_tree(
        &repository_root()?.join("deploy/observability-platform"),
        root.path(),
    )?;
    std::fs::write(
        root.path().join("baukit-check.toml"),
        "[observability]\n\n[[observability.packs]]\ndashboards = [\"dashboards\"]\nrules = [\"alerts\", \"recording-rules\"]\nmetrics = [\"metrics.txt\"]\ncatalog = false\n",
    )?;
    let (python_code, python) =
        python_problems_with(root.path(), &["--allowlist", "metrics.txt", "--no-catalog"])?;
    let (rust_code, rust) = rust_problems(root.path())?;
    assert_eq!((rust_code, rust), (python_code, python));
    ensure!(python_code == 0, "baukit's platform pack must pass");
    Ok(())
}

#[test]
fn pack_metrics_stay_inside_their_pack() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(
        root.path(),
        "baukit-check.toml",
        "[observability]\nrules = [\"app\"]\n\n[[observability.packs]]\nrules = [\"platform\"]\nmetrics = [\"platform-metrics.txt\"]\ncatalog = false\n",
    )?;
    write(root.path(), "platform-metrics.txt", "kube_pod_info\n")?;
    let rule = |expression: &str| {
        format!("groups:\n  - name: g\n    rules:\n      - alert: A\n        expr: {expression}\n")
    };
    write(
        root.path(),
        "app/app.yml",
        &rule("kube_pod_info + http_requests_total"),
    )?;
    write(
        root.path(),
        "platform/platform.yml",
        &rule("kube_pod_info + http_requests_total + up"),
    )?;
    let (code, problems) = rust_problems(root.path())?;
    ensure!(code == PYTHON_FINDINGS_EXIT, "baukit exited {code}");
    assert_eq!(
        problems,
        vec![
            "app/app.yml:5: unknown metric 'kube_pod_info'",
            "platform/platform.yml:5: unknown metric 'http_requests_total'",
        ]
    );
    Ok(())
}

fn write(root: &Path, path: &str, content: &str) -> Result<()> {
    let file = root.join(path);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(file, content)?;
    Ok(())
}

#[test]
fn without_configuration_the_rule_notes_and_passes() -> Result<()> {
    let root = tempfile::tempdir()?;
    let output = Command::new(env!("CARGO_BIN_EXE_baukit"))
        .args(["check", "observability", "--root"])
        .arg(root.path())
        .output()?;
    ensure!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout)?,
        "observability: baukit-check.toml: note: not configured; add an [observability] table to check dashboards and rules\nobservability: ok\n"
    );
    Ok(())
}

#[test]
fn product_checks_cover_emitted_metrics_naming_and_datasources() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(
        root.path(),
        "baukit-check.toml",
        "[observability]\ndashboards = [\"ops/dashboards\"]\nrules = [\"ops/rules\", \"ops/missing.yml\"]\nsources = [\"backend\"]\ndatasource-uids = [\"prometheus\"]\nmetric-prefix = \"shop_\"\n",
    )?;
    write(
        root.path(),
        "backend/src/metrics.rs",
        "pub fn record() {\n    metrics::counter!(\"shop_orders_total\").increment(1);\n    metrics::gauge!(\"shop_backlog_total\").set(1.0);\n    metrics::histogram!(\"orders_latency\").record(1.0);\n    metrics::counter!(\"http_requests_total\").increment(1);\n}\n",
    )?;
    write(
        root.path(),
        "ops/dashboards/shop.json",
        r#"{"panels": [
  {"datasource": {"uid": "prometheus"}, "targets": [{"expr": "rate(shop_orders_total[5m]) + orders_latency_count"}]},
  {"datasource": {"uid": "${DS_PROMETHEUS}"}, "targets": [{"expr": "shop:orders:rate5m"}]},
  {"datasource": {"uid": "grafanacloud-prom"}, "targets": []}
]}"#,
    )?;
    write(
        root.path(),
        "ops/rules/shop.yml",
        "groups:\n  - name: shop\n    rules:\n      - record: shop:orders:rate5m\n        expr: sum(rate(shop_orders_total[5m]))\n      - record: shop_orders_total\n        expr: sum(shop_orders_total)\n",
    )?;
    let (code, problems) = rust_problems(root.path())?;
    ensure!(code == PYTHON_FINDINGS_EXIT, "baukit exited {code}");
    let mut expected = vec![
        "backend/src/metrics.rs:3: gauge `shop_backlog_total` must not end with `_total`",
        "backend/src/metrics.rs:3: no dashboard or alert uses emitted metric `shop_backlog_total`; add a panel or an alert, or delete the metric",
        "backend/src/metrics.rs:4: product metric `orders_latency` must start with `shop_`",
        "ops/dashboards/shop.json.panels[1].datasource: datasource variable `DS_PROMETHEUS` is not declared in templating or __inputs",
        "ops/dashboards/shop.json.panels[2].datasource: datasource uid `grafanacloud-prom` is neither a datasource variable nor in observability.datasource-uids",
        "ops/missing.yml: configured in [observability] but does not exist",
        "ops/rules/shop.yml:7: recording rule 'shop_orders_total' shadows an emitted metric",
    ];
    expected.sort_unstable();
    assert_eq!(problems, expected);
    Ok(())
}

const USED: &str = "counter!(\"shop_orders_total\")";
const DASHBOARD: &str = r#"{"panels": [{"targets": [{"expr": "shop:orders:rate5m"}]}]}"#;
const CONFIG: &str = "[observability]\ndashboards = [\"ops/dashboards\"]\nrules = [\"ops/rules\"]\nsources = [\"backend\"]\n";

fn unused(name: &str) -> String {
    format!(
        "backend/metrics.rs:1: no dashboard or alert uses emitted metric `{name}`; add a panel or an alert, or delete the metric"
    )
}

fn problems_of(config: &str, source: &str, dashboard: &str, rules: &str) -> Result<Vec<String>> {
    let root = tempfile::tempdir()?;
    write(root.path(), "baukit-check.toml", config)?;
    write(
        root.path(),
        "backend/metrics.rs",
        &format!("fn record() {{ {source}; }}"),
    )?;
    write(root.path(), "ops/dashboards/shop.json", dashboard)?;
    write(
        root.path(),
        "ops/rules/shop.yml",
        &format!("groups:\n  - name: shop\n    rules:\n{rules}"),
    )?;
    Ok(rust_problems(root.path())?.1)
}

#[test]
fn a_metric_is_used_by_an_alert_or_through_a_queried_recording() -> Result<()> {
    let alert = "      - alert: A\n        expr: rate(shop_orders_total[5m]) > 1\n";
    let recording =
        "      - record: shop:orders:rate5m\n        expr: rate(shop_orders_total[5m])\n";
    let none = Vec::<String>::new();
    assert_eq!(problems_of(CONFIG, USED, "{}", alert)?, none);
    assert_eq!(problems_of(CONFIG, USED, DASHBOARD, recording)?, none);
    assert_eq!(
        problems_of(CONFIG, USED, "{}", recording)?,
        vec![unused("shop_orders_total")]
    );
    Ok(())
}

#[test]
fn emitting_metrics_needs_the_table_and_a_dashboard_or_alert() -> Result<()> {
    assert_eq!(
        problems_of("", USED, "{}", "")?,
        vec![
            "backend/metrics.rs:1: the repository emits metrics, but baukit-check.toml has no [observability] table that names its dashboards and alerts"
        ]
    );
    assert_eq!(
        problems_of("[observability]\n", USED, DASHBOARD, "")?,
        vec![unused("shop_orders_total")]
    );
    Ok(())
}

#[test]
fn an_emitted_catalog_metric_needs_no_product_dashboard() -> Result<()> {
    let catalog = "counter!(\"db_pool_acquire_timeouts_total\")";
    assert_eq!(
        problems_of(CONFIG, catalog, "{}", "")?,
        Vec::<String>::new()
    );
    Ok(())
}

const NO_BUCKETS: &str = "histogram `shop_checkout_seconds` has no buckets, so Prometheus gets a summary without `shop_checkout_seconds_bucket`; pass its buckets to `TelemetryBuilder::histogram_buckets`";

#[test]
fn a_rule_on_the_buckets_of_a_histogram_without_buckets_fails() -> Result<()> {
    let emitted = "histogram!(\"shop_checkout_seconds\")";
    let registered = "histogram!(\"shop_checkout_seconds\"); telemetry.histogram_buckets(\"shop_checkout_seconds\", &[0.5, 2.0])";
    let alert =
        "      - alert: A\n        expr: rate(shop_checkout_seconds_bucket{le=\"2.0\"}[5m]) > 1\n";
    let panel =
        r#"{"panels": [{"targets": [{"expr": "rate(shop_checkout_seconds_bucket[5m])"}]}]}"#;
    assert_eq!(
        problems_of(CONFIG, emitted, panel, alert)?,
        vec![
            format!("ops/dashboards/shop.json.panels[0].targets[0].expr: {NO_BUCKETS}"),
            format!("ops/rules/shop.yml:5: {NO_BUCKETS}"),
        ]
    );
    assert_eq!(
        problems_of(CONFIG, registered, panel, alert)?,
        Vec::<String>::new()
    );
    Ok(())
}

#[test]
fn a_listed_histogram_without_buckets_fails_at_its_line() -> Result<()> {
    let root = tempfile::tempdir()?;
    write(
        root.path(),
        "baukit-check.toml",
        &format!("{CONFIG}metrics = [\"metrics.txt\"]\n"),
    )?;
    write(
        root.path(),
        "metrics.txt",
        "# Shop\nshop_checkout_seconds histogram\n",
    )?;
    write(
        root.path(),
        "backend/metrics.rs",
        "fn record() { histogram!(\"shop_checkout_seconds\"); }",
    )?;
    write(root.path(), "ops/dashboards/shop.json", "{}")?;
    write(
        root.path(),
        "ops/rules/shop.yml",
        "groups:\n  - name: shop\n    rules:\n      - alert: A\n        expr: rate(shop_checkout_seconds_count[5m]) > 1\n",
    )?;
    assert_eq!(
        rust_problems(root.path())?.1,
        vec![format!("metrics.txt:2: {NO_BUCKETS}")]
    );
    Ok(())
}

#[test]
fn names_come_from_constants_and_an_unresolvable_name_fails() -> Result<()> {
    let constant = "const ORDERS: &str = \"shop_orders_total\"; counter!(ORDERS)";
    assert_eq!(
        problems_of(CONFIG, constant, "{}", "")?,
        vec![unused("shop_orders_total")]
    );
    assert_eq!(
        problems_of(CONFIG, "counter!(name())", "{}", "")?,
        vec![
            "backend/metrics.rs:1: cannot resolve metric name `name ()`; use a string literal or a constant"
        ]
    );
    Ok(())
}

#[test]
fn baukits_dashboards_and_alerts_use_every_metric_its_crates_emit() -> Result<()> {
    assert_eq!(rust_problems(&repository_root()?)?, (0, Vec::new()));
    Ok(())
}
