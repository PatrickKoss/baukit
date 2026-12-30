#!/usr/bin/env python3
"""Lint observability expressions against Baukit's telemetry contract."""

from __future__ import annotations

import argparse
import contextlib
import json
import os
import re
import sys
from collections.abc import Sequence
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
OBSERVABILITY = ROOT / "deploy" / "observability"
# Baukit's own packs and the --runbooks directory the gate passes for each.
BAUKIT_RUNBOOKS = {
    OBSERVABILITY: ROOT / "docs" / "runbooks" / "app",
    ROOT / "deploy" / "observability-platform": ROOT / "docs" / "runbooks" / "platform",
}
RUNBOOK_PLACEHOLDER = "RUNBOOK_BASE_URL/"
RULE_DIRECTORIES = ("recording-rules", "alerts", "rules")
# LogQL alerts: their runbooks are checked, their expressions are not PromQL.
RUNBOOK_ONLY_DIRECTORIES = ("loki-rules",)
RULE_START = re.compile(r"^\s*-\s*(alert|record):\s*(\S+)")
RUNBOOK_URL = re.compile(r"^\s*runbook_url:\s*[\"']?([^\"'\s]+)")

# Source of truth: docs/platform/telemetry-spec.md, section 2.
SPEC_METRICS = (
    "http_requests_total",
    "mcp_requests_total",
    "mcp_authentication_policy_decisions_total",
    "mcp_authentication_policy_duration_seconds",
    "mcp_introspection_cache_requests_total",
    "mcp_request_duration_seconds",
    "http_request_duration_seconds",
    "http_requests_in_flight",
    "http_requests_shed_total",
    "webhook_requests_total",
    "auth_key_cache_requests_total",
    "http_rate_limit_decisions_total",
    "fixed_window_amount_budget_decisions_total",
    "build_info",
    "db_pool_connections_max",
    "db_pool_connections_idle",
    "db_pool_connections_in_use",
    "db_pool_acquire_duration_seconds",
    "db_pool_acquire_timeouts_total",
    "worker_job_runs_total",
    "worker_job_duration_seconds",
    "worker_queue_oldest_age_seconds",
    "process_cpu_seconds_total",
    "process_resident_memory_bytes",
    "process_open_fds",
    "process_max_fds",
    "process_start_time_seconds",
    "tokio_runtime_workers",
    "tokio_runtime_alive_tasks",
    "tokio_runtime_global_queue_depth",
    "tokio_runtime_busy_seconds_total",
    "worker_queue_depth",
    "worker_lease_expired_total",
    "worker_job_deferrals_total",
    "egress_requests_total",
    "egress_request_duration_seconds",
    "egress_circuit_state",
    "egress_circuit_transitions_total",
    "egress_destination_info",
    "push_notifications_total",
    "push_receipts_total",
    "suite_deliveries_total",
    "suite_events_ingested_total",
    "suite_emission_skipped_total",
    "suite_cleanup_failures_total",
    "platform_member_reads_total",
    "platform_member_requests_checked_timestamp_seconds",
    "platform_member_requests_oldest_age_seconds",
    "mcp_tool_calls_total",
    "mcp_tool_duration_seconds",
    "sync_pull_rows_total",
    "sync_push_mutations_total",
    "sync_conflicts_total",
    "auth_decisions_total",
    "erasure_steps_total",
    "data_subject_requests_total",
    "credential_vault_operations_total",
    "integration_token_renewals_total",
    "readiness_check_status",
    "audit_chain_verifications_total",
    "audit_chain_broken_tenants",
    "audit_chain_last_verified_timestamp_seconds",
    "audit_archive_runs_total",
    "audit_archive_oldest_due_age_seconds",
    "audit_archive_oldest_due_updated_timestamp_seconds",
    "audit_archive_broken_chains",
    "audit_archive_last_verified_timestamp_seconds",
    "audit_archive_oldest_held_age_seconds",
    "audit_archive_oldest_held_updated_timestamp_seconds",
    "audit_archive_refused_timestamp_seconds",
    "audit_archive_claimed_timestamp_seconds",
    "maintenance_deleted_rows_total",
    "maintenance_purges_total",
    "background_loop_last_success_timestamp_seconds",
    "background_loop_started_timestamp_seconds",
    "background_loop_interval_seconds",
    "baukit_assertion_failures_total",
    "panics_total",
    "baukit_feature_flag_evaluations_total",
    "credential_issued_timestamp_seconds",
    "credential_expiry_timestamp_seconds",
    "secret_reloads_total",
    "secret_reload_rejected",
    "secret_reload_last_success_timestamp_seconds",
    "data_key_age_seconds",
    "data_key_root_key_age_seconds",
    "data_key_rotation_overdue_seconds",
    "data_key_rows",
    "data_key_state_changes_total",
    "data_key_unopenable_keys",
    "data_key_unopenable_rows",
)

PROMETHEUS_BUILTINS = {"up"}
KUBE_STATE_METRICS = (
    "kube_cronjob_created",
    "kube_cronjob_next_schedule_time",
    "kube_cronjob_spec_suspend",
    "kube_cronjob_status_active",
    "kube_cronjob_status_last_schedule_time",
    "kube_cronjob_status_last_successful_time",
)
HISTOGRAM_SUFFIXES = ("_bucket", "_count", "_sum")
HISTOGRAM_MARKER = "histogram"
METRIC_NAME = re.compile(r"^[A-Za-z_:][A-Za-z0-9_:]*$")
HISTOGRAM_METRICS = {
    "mcp_authentication_policy_duration_seconds",
    "mcp_request_duration_seconds",
    "http_request_duration_seconds",
    "db_pool_acquire_duration_seconds",
    "worker_job_duration_seconds",
    "egress_request_duration_seconds",
    "mcp_tool_duration_seconds",
}
BUCKET_TABLE_FILE = ROOT / "rust/crates/baukit-telemetry/src/buckets.rs"
BUCKET_TABLE = re.compile(r"const METRIC_BUCKETS\b.*?= \[(.*?)^\];", re.DOTALL | re.MULTILINE)
METRIC_SELECTOR = re.compile(r"(?<![A-Za-z0-9_:])([A-Za-z_:][A-Za-z0-9_:]*)\s*(?=\{|\[)")
IDENTIFIER = re.compile(r"(?<![A-Za-z0-9_:])([A-Za-z_:][A-Za-z0-9_:]*)")
RECORD_NAME = re.compile(r"^\s*-?\s*record:\s*([A-Za-z_:][A-Za-z0-9_:]*)\s*$", re.MULTILINE)
FORBIDDEN_PLURAL = re.compile(r"\bhttp_requests_duration_seconds(?:_[a-z]+)?\b")
LOKI_SERVICE_NAME = re.compile(r"\{[^}\n]*\bservice_name\s*(?:=|!=|=~|!~)")
STATUS_CLASS = re.compile(r"\bstatus\s*(?:=|!=|=~|!~)\s*[\"'](?:[1-5][xX]{2})[\"']")
QUOTED = re.compile(r'"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])*\'|`[^`]*`')
PROMQL_KEYWORDS = {
    "and",
    "bool",
    "end",
    "group_left",
    "group_right",
    "ignoring",
    "json",  # LogQL parser stage used by the dashboard log panel.
    "offset",
    "on",
    "or",
    "start",
    "unless",
}


def dashboard_expressions(path: Path) -> list[tuple[str, str]]:
    try:
        document = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        raise ValueError(f"{path}: invalid dashboard JSON: {error}") from error

    expressions: list[tuple[str, str]] = []

    def visit(value: object, location: str) -> None:
        if isinstance(value, dict):
            for key, child in value.items():
                child_location = f"{location}.{key}"
                if key == "expr" and isinstance(child, str):
                    expressions.append((child_location, child))
                visit(child, child_location)
        elif isinstance(value, list):
            for index, child in enumerate(value):
                visit(child, f"{location}[{index}]")

    visit(document, display_path(path))
    return expressions


def display_path(path: Path) -> str:
    """Show a path relative to Baukit or the working directory when possible."""
    resolved = path.resolve()
    for base in (ROOT, Path.cwd().resolve()):
        if resolved.is_relative_to(base):
            return str(resolved.relative_to(base))
    return str(resolved)


def lint_expression(
    location: str,
    expression: str,
    allowed_metrics: set[str],
    problems: list[str],
) -> None:
    if FORBIDDEN_PLURAL.search(expression):
        problems.append(f"{location}: forbidden plural HTTP duration metric")
    if LOKI_SERVICE_NAME.search(expression):
        problems.append(f"{location}: service_name is forbidden in Loki label selectors")
    if STATUS_CLASS.search(expression):
        problems.append(f"{location}: status classes are forbidden metric label values")

    references = metric_references(expression)
    if any("worker_job_" in metric for metric in references):
        unquoted = QUOTED.sub(" ", expression)
        for labels in re.findall(
            r"\b(?:by|without|on|ignoring|group_left|group_right)\s*\(([^)]*)\)",
            unquoted,
        ):
            if {label.strip() for label in labels.split(",")} & {"job", "exported_job"}:
                problems.append(f"{location}: worker handler types must use job_kind, not job")

    for metric in sorted(references):
        if metric not in allowed_metrics:
            problems.append(f"{location}: unknown metric {metric!r}")


def strip_log_pipelines(text: str) -> str:
    """Blank LogQL pipeline stages: each `|` up to the next top-level `|` or unmatched `)`.

    PromQL has no `|` operator, so this only removes LogQL parsers (json, logfmt, pattern,
    regexp), formatters (line_format, label_format), unwrap and label filters after a parser.
    """
    kept: list[str] = []
    index = 0
    while index < len(text):
        if text[index] != "|":
            kept.append(text[index])
            index += 1
            continue
        depth = 0
        index += 1
        while index < len(text):
            character = text[index]
            if character == "|" and depth == 0:
                break
            if character == ")":
                if depth == 0:
                    break
                depth -= 1
            elif character == "(":
                depth += 1
            index += 1
        kept.append(" ")
    return "".join(kept)


def metric_references(expression: str) -> set[str]:
    """Return metric identifiers while excluding functions, labels and LogQL stages."""
    sanitized = strip_log_pipelines(QUOTED.sub(" ", expression))
    references = set(METRIC_SELECTOR.findall(sanitized))
    sanitized = re.sub(r"\{[^}]*\}", " ", sanitized)
    sanitized = re.sub(r"\[[^]]*\]", " ", sanitized)
    sanitized = re.sub(
        r"\b(?:by|without|on|ignoring|group_left|group_right)\s*\([^)]*\)",
        " ",
        sanitized,
    )

    for match in IDENTIFIER.finditer(sanitized):
        identifier = match.group(1)
        if identifier in PROMQL_KEYWORDS:
            continue
        following = sanitized[match.end() :].lstrip()
        if following.startswith("("):
            continue
        references.add(identifier)
    return references


def rule_expressions(content: str) -> list[tuple[int, str]]:
    """Extract inline and block-scalar PromQL expressions from rule YAML."""
    lines = content.splitlines()
    expressions: list[tuple[int, str]] = []
    index = 0
    while index < len(lines):
        match = re.match(r"^(\s*)expr:\s*(.*)$", lines[index])
        if match is None:
            index += 1
            continue

        indentation = len(match.group(1))
        remainder = match.group(2).strip()
        line_number = index + 1
        if remainder not in {"", "|", ">", "|-", ">-", "|+", ">+"}:
            if len(remainder) > 1 and remainder[0] == remainder[-1] and remainder[0] in "\"'":
                remainder = remainder[1:-1]
            expressions.append((line_number, remainder))
            index += 1
            continue

        block: list[str] = []
        index += 1
        while index < len(lines):
            line = lines[index]
            if line.strip() and len(line) - len(line.lstrip()) <= indentation:
                break
            if line.strip():
                block.append(line.strip())
            index += 1
        expressions.append((line_number, "\n".join(block)))
    return expressions


class ConfigurationError(Exception):
    """Invalid command-line input that prevents linting."""


def parse_arguments(argv: Sequence[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Lint dashboards, alerts, and recording rules against metric names."
    )
    parser.add_argument(
        "--observability-root",
        type=Path,
        default=OBSERVABILITY,
        metavar="DIR",
        help="directory holding dashboards/, alerts/, and recording-rules/ "
        "(default: Baukit's deploy/observability)",
    )
    parser.add_argument(
        "--allowlist",
        type=Path,
        metavar="FILE",
        help="product metric names, one per line; append 'histogram' to also allow "
        "the _bucket, _count, and _sum series; # starts a comment",
    )
    parser.add_argument(
        "--no-catalog",
        action="store_true",
        help="allow only the allowlist, 'up' and local recording rules, not Baukit's "
        "metric catalog (for packs over third-party metrics)",
    )
    parser.add_argument(
        "--rules",
        type=Path,
        action="append",
        default=[],
        metavar="FILE",
        help="extra Prometheus rule file outside the observability root; repeatable",
    )
    parser.add_argument(
        "--runbooks",
        type=Path,
        metavar="DIR",
        help="directory holding <slug>.md for each 'runbook_url: RUNBOOK_BASE_URL/<slug>' "
        "and require a runbook_url that resolves to a file on every alert (OB-L11)",
    )
    parser.add_argument(
        "--repo-root",
        type=Path,
        default=Path(),
        metavar="DIR",
        help="directory that a relative runbook_url path resolves against "
        "(default: the working directory)",
    )
    parser.add_argument(
        "--require-used",
        action="store_true",
        help="fail an allowlist metric that no dashboard or rule uses (OB-L11)",
    )
    return parser.parse_args(list(argv))


def read_allowlist(path: Path) -> tuple[set[str], set[str]]:
    """Return product metric names and the subset that are histograms."""
    try:
        lines = path.read_text(encoding="utf-8").splitlines()
    except OSError as error:
        raise ConfigurationError(f"{path}: cannot read allowlist: {error}") from error

    names: set[str] = set()
    histograms: set[str] = set()
    for line_number, line in enumerate(lines, start=1):
        fields = line.split("#", 1)[0].split()
        if not fields:
            continue
        location = f"{display_path(path)}:{line_number}"
        name, kind = fields[0], fields[1:]
        if METRIC_NAME.fullmatch(name) is None:
            raise ConfigurationError(f"{location}: invalid metric name {name!r}")
        if kind not in ([], [HISTOGRAM_MARKER]):
            raise ConfigurationError(
                f"{location}: expected a metric name and optional {HISTOGRAM_MARKER!r}"
            )
        if name in names:
            raise ConfigurationError(f"{location}: duplicate metric name {name!r}")
        names.add(name)
        if kind:
            histograms.add(name)
    return names, histograms


def rule_paths(
    observability: Path, extra_rules: Sequence[Path], directories: Sequence[str] = RULE_DIRECTORIES
) -> list[Path]:
    paths = [
        path
        for directory in directories
        for pattern in ("*.yml", "*.yaml")
        for path in (observability / directory).glob(pattern)
    ]
    return sorted(paths + list(extra_rules))


def alert_runbooks(content: str) -> list[tuple[int, str, str | None]]:
    """Return (line, alert name, runbook_url or None) for each alert rule in a rule file."""
    alerts: list[tuple[int, str, str | None]] = []
    in_alert = False
    for line_number, line in enumerate(content.splitlines(), start=1):
        start = RULE_START.match(line)
        if start is not None:
            in_alert = start.group(1) == "alert"
            if in_alert:
                alerts.append((line_number, start.group(2), None))
            continue
        url = RUNBOOK_URL.match(line)
        if url is not None and in_alert:
            line_start, alert, _ = alerts[-1]
            alerts[-1] = (line_start, alert, url.group(1))
    return alerts


def runbook_problem(url: str | None, runbooks: Path | None, repo_root: Path) -> str | None:
    """Why `url` does not resolve to a runbook file in the repository, or None when it does."""
    if url is None:
        return "has no runbook_url"
    if url.startswith(RUNBOOK_PLACEHOLDER):
        if runbooks is None:
            return f"uses {RUNBOOK_PLACEHOLDER}<slug>; pass --runbooks with the runbook directory"
        target = runbooks / f"{url.removeprefix(RUNBOOK_PLACEHOLDER)}.md"
    elif "://" in url or url.startswith("/"):
        return (
            f"runbook_url {url!r} must be {RUNBOOK_PLACEHOLDER}<slug> or a path in the repository"
        )
    else:
        target = repo_root / url
    if not target.is_file():
        return f"runbook_url {url!r} does not resolve to a file ({display_path(target)})"
    return None


def lint_runbooks(
    documents: Sequence[tuple[Path, str]],
    runbooks: Path | None,
    repo_root: Path,
    problems: list[str],
) -> None:
    for path, content in documents:
        for line_number, alert, url in alert_runbooks(content):
            problem = runbook_problem(url, runbooks, repo_root)
            if problem is not None:
                problems.append(f"{display_path(path)}:{line_number}: alert {alert} {problem}")


def lint_unused_product_metrics(
    product_metrics: set[str],
    referenced: set[str],
    allowlist: Path,
    problems: list[str],
) -> None:
    for name in sorted(product_metrics - referenced):
        problems.append(
            f"{display_path(allowlist)}: product metric {name!r} is not used by any "
            "dashboard or alert; chart or alert on it, or drop it from the allowlist"
        )


def referenced_metrics(
    dashboard_paths: Sequence[Path], documents: Sequence[tuple[Path, str]]
) -> set[str]:
    expressions: list[str] = []
    for path in dashboard_paths:
        with contextlib.suppress(ValueError):
            expressions.extend(expression for _, expression in dashboard_expressions(path))
    for _, content in documents:
        expressions.extend(expression for _, expression in rule_expressions(content))
    references: set[str] = set()
    for expression in expressions:
        for name in metric_references(expression):
            references.add(name)
            for suffix in HISTOGRAM_SUFFIXES:
                references.add(name.removesuffix(suffix))
    return references


def read_rule_documents(paths: Sequence[Path], problems: list[str]) -> list[tuple[Path, str]]:
    documents: list[tuple[Path, str]] = []
    for path in paths:
        try:
            documents.append((path, path.read_text(encoding="utf-8")))
        except OSError as error:
            problems.append(f"{path}: cannot read rule file: {error}")
    return documents


def allowed_metric_names(
    product_metrics: set[str],
    product_histograms: set[str],
    local_recordings: set[str],
    catalog: bool = True,
) -> set[str]:
    catalog_metrics = {*SPEC_METRICS, *KUBE_STATE_METRICS} if catalog else set()
    catalog_histograms = HISTOGRAM_METRICS if catalog else set()
    exposed_metrics = catalog_metrics | product_metrics
    for histogram in catalog_histograms | product_histograms:
        exposed_metrics.update(f"{histogram}{suffix}" for suffix in HISTOGRAM_SUFFIXES)
    return exposed_metrics | PROMETHEUS_BUILTINS | local_recordings


def registered_histograms(source: str) -> set[str]:
    table = BUCKET_TABLE.search(source)
    return set(re.findall(r'"([a-z_]+)"', table.group(1))) if table else set()


def lint_histogram_buckets(source: str, problems: list[str]) -> None:
    registered = registered_histograms(source)
    location = display_path(BUCKET_TABLE_FILE)
    problems.extend(
        f"{location}: catalog histogram '{metric}' has no buckets, so it is scraped as a summary"
        for metric in sorted(HISTOGRAM_METRICS - registered)
    )
    problems.extend(
        f"{location}: '{metric}' has buckets but the catalog does not call it a histogram"
        for metric in sorted(registered - HISTOGRAM_METRICS)
    )


def lint_dashboards(paths: Sequence[Path], allowed_metrics: set[str], problems: list[str]) -> None:
    for path in paths:
        try:
            expressions = dashboard_expressions(path)
        except ValueError as error:
            problems.append(str(error))
            continue
        for location, expression in expressions:
            lint_expression(location, expression, allowed_metrics, problems)


def lint_rules(
    documents: Sequence[tuple[Path, str]], allowed_metrics: set[str], problems: list[str]
) -> None:
    for path, content in documents:
        location = display_path(path)
        for line_number, expression in rule_expressions(content):
            lint_expression(f"{location}:{line_number}", expression, allowed_metrics, problems)


def load_product_metrics(allowlist: Path | None) -> tuple[set[str], set[str]]:
    if allowlist is None:
        return set(), set()
    return read_allowlist(allowlist)


def main(argv: Sequence[str] = ()) -> int:
    arguments = parse_arguments(argv)
    observability = arguments.observability_root
    try:
        if not observability.is_dir():
            raise ConfigurationError(f"{observability}: observability root is not a directory")
        product_metrics, product_histograms = load_product_metrics(arguments.allowlist)
    except ConfigurationError as error:
        print(f"Observability metric-name lint cannot run: {error}", file=sys.stderr)
        return 2

    problems: list[str] = []
    paths = rule_paths(observability, arguments.rules)
    rule_documents = read_rule_documents(paths, problems)
    local_recordings = {
        name for _, content in rule_documents for name in RECORD_NAME.findall(content)
    }
    allowed_metrics = allowed_metric_names(
        product_metrics, product_histograms, local_recordings, catalog=not arguments.no_catalog
    )

    if observability.resolve() == OBSERVABILITY:
        lint_histogram_buckets(BUCKET_TABLE_FILE.read_text(encoding="utf-8"), problems)

    dashboard_paths = sorted((observability / "dashboards").glob("*.json"))
    lint_dashboards(dashboard_paths, allowed_metrics, problems)
    lint_rules(rule_documents, allowed_metrics, problems)
    runbook_documents = rule_documents + read_rule_documents(
        rule_paths(observability, (), RUNBOOK_ONLY_DIRECTORIES), problems
    )
    if arguments.runbooks is not None:
        lint_runbooks(runbook_documents, arguments.runbooks, arguments.repo_root, problems)
    if arguments.require_used and arguments.allowlist is not None:
        lint_unused_product_metrics(
            product_metrics,
            referenced_metrics(dashboard_paths, rule_documents),
            arguments.allowlist,
            problems,
        )

    if problems:
        print("Observability metric-name lint failed:", file=sys.stderr)
        for problem in problems:
            print(f"- {problem}", file=sys.stderr)
        return 1

    if counts := os.environ.get("BAUKIT_GATE_COUNTS"):
        with Path(counts).open("a", encoding="utf-8") as output:
            output.write(f"checked {len(dashboard_paths) + len(paths)} dashboards and rule files\n")
    print(
        f"Observability metric-name lint passed: "
        f"{len(dashboard_paths)} dashboard(s), {len(paths)} rule file(s), "
        f"{len(local_recordings)} local recording rule(s)."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
