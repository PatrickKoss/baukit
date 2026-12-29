# Baukit observability pack

This directory contains the portable application dashboard, Prometheus recording rules, alert rules, Kubernetes provisioning, and a live verification harness for the metric and log contract in [`docs/platform/telemetry-spec.md`](../../docs/platform/telemetry-spec.md). Target discovery must attach the bounded `product`, `service`, `environment`, and `namespace` labels; these are platform labels, not additional application metric dimensions.

## Kubernetes provisioning

Install the pack into the observability namespace:

```sh
helm upgrade --install baukit-observability deploy/observability \
  --namespace observability --create-namespace \
  --set runbookBaseUrl=https://github.com/PatrickKoss/baukit/blob/main/docs/runbooks/app
```

The chart emits separate dashboard, recording-rule, and alert-rule ConfigMaps. The dashboard has `grafana_dashboard: "1"`, the default discovery label used by Grafana dashboard sidecars. Labels and annotations can be extended through `dashboardConfigMap` and `ruleConfigMaps` values.

When the cluster advertises `monitoring.coreos.com/v1/PrometheusRule`, the chart also combines the exact shipped recording and alert groups into a `PrometheusRule`. Ensure the Prometheus instance's `spec.ruleSelector` admits `app.kubernetes.io/part-of: baukit-observability`; no product needs to copy rule content into a manifest. Set `prometheusRule.enabled=false` if another rule loader consumes the ConfigMaps. The application chart's `serviceMonitor.enabled=true` supplies scrape discovery separately, because scrape targets belong to each product release.

Plain Prometheus installations can mount the `*-recording-rules` and `*-alert-rules` ConfigMaps and use the paths below. The ConfigMaps keep their source filenames stable.

## Grafana

Outside Kubernetes, provision `dashboards/baukit-service-overview.json` with Grafana's file dashboard provider, or import it through the Grafana UI. Select Prometheus and Loki through the dashboard's `${DS_PROMETHEUS}` and `${DS_LOKI}` datasource variables. The Loki panel uses only the allowed `service` and `environment` labels; `product` remains a Prometheus-only filter because it is not an allowed Loki label. The "CSP violation reports" panel selects the web component's logs as `service="<product>-web"`, because web pods export no metrics and never appear in the `service` variable.

A minimal provisioning layout is:

```yaml
apiVersion: 1
providers:
  - name: baukit
    type: file
    options:
      path: /var/lib/grafana/dashboards/baukit
```

Mount the dashboard JSON below that path. The dashboard groups its panels in rows by subject and uses every metric the Baukit crates emit, including incoming webhooks by sender and outcome and audit archive status. The rows for MCP, sync, suite events, and privacy and audit start collapsed, because only some products use them. Datasource UIDs are deliberately not fixed, so the same dashboard can be imported in local, testing, staging, and production Grafana instances.

## Prometheus

Mount both rule files and include them in `prometheus.yml`:

```yaml
rule_files:
  - /etc/prometheus/rules/baukit-recording/*.rules.yml
  - /etc/prometheus/rules/baukit-alerts/*.rules.yml
```

Load recording rules before evaluating alerts. Prometheus evaluates groups independently, so allow at least one recording interval after deployment before interpreting alert state. The `baukit-edges.rules.yml` recording rules remember egress calls and accepted webhooks for 90 days for platform observation. Alert rules include the five audit archive alerts (`BaukitAuditArchiveBroken`, `BaukitAuditArchiveOverdue`, `BaukitAuditArchiveStale`, `BaukitAuditArchiveExpiredHeld`, and `BaukitAuditArchiveRefused`).

## SLO and threshold tuning

The shipped availability template assumes a 99.9% SLO: the burn-rate recording rules divide the 5xx ratio by a `0.001` error budget. The 5m to 6h ratios end with `or on() vector(0)`, so an idle or all-success window renders as zero instead of disappearing; the 1d and 3d ratios do not. The fast pair uses 5m/1h windows at `14.4x`; the sustained pair uses 30m/6h windows at `6x`; the ticket tier (`BaukitErrorBudgetBurnTicket`) uses 1d/3d windows at `1x`. A product adopting a different SLO must change every divisor and review all three thresholds together.

The latency SLI is the share of requests that finish under 0.5s, read from the `le="0.5"` bucket of `http_request_duration_seconds`. `baukit:http_requests_under_target:ratio5m` records it per route. The SLO is 99% under the target, so the latency burn rates divide by a `0.01` budget, and `BaukitLatencyBudgetBurnTicket` fires at `1x` over 1d/3d. A product with another target must pick a bucket boundary from telemetry spec section 2.1 and change the bucket and the divisor together.

Every burn-rate alert needs at least 100 requests in its long window (`baukit:http_requests:increase1h`, `increase6h`, `increase3d`) and a minimum of bad ones (`baukit:http_requests_5xx:increase*`, `baukit:http_requests_over_target:increase3d`): 5 for the fast and slow pairs and 25 for the tickets. A request count alone is not enough. With a 1% budget, 4 slow requests out of 360 are a burn of 1.1x, and with a 0.1% budget a single failure out of 100 is a burn of 10x.

The minimums come from one rule: a healthy service, one that spends half its budget at random moments, gets less than one false alert per year from each pair, also at the traffic where false alerts are most likely. That traffic is the one where the minimum is just over the threshold, `minimum / (threshold * budget)` requests per long window. A simulation of 400 to 1,000 years of such a service, with both windows and the `for` time, gives:

| Pair | Threshold | Minimum | False alerts per year | With a lower minimum |
|---|---|---|---|---|
| 5m/1h | 14.4x | 5 | 0.04 | 0.36 at 4, 3.7 at 3 |
| 30m/6h | 6x | 5 | 0.34 | 1.7 at 4, 7.6 at 3 |
| 1d/3d | 1x | 25 | 0.63 | 1.3 at 22, 4.0 at 17 |

The minimum depends on the threshold and not on the budget, so both ticket alerts use 25 and a product with another SLO keeps these numbers. The price is at low traffic: a ticket for 360 requests in 3 days needs 25 bad ones, which is 7%. A smaller leak on such a service stays visible only in the remaining budget on the dashboard. The `slo:` alerts of the baukit-app chart and `BaukitTraefikServiceErrorBudgetBurnFast` use the same 100 and 5.

The MCP error ratio alert needs one request every 20 seconds and the database acquire p95 alert one acquisition every 10 seconds. The 1d and 3d recording rules run every 5 minutes because their long ranges are expensive. The service overview dashboard shows the remaining 30-day budget for both SLIs. These server-side SLIs see nothing when every pod is down; the platform pack's `BaukitTraefikServiceErrorBudgetBurnFast` covers that from the edge.

The default HTTP latency thresholds are p95 > 0.5s and p99 > 1s for ten minutes. Database saturation defaults to 90%, database acquire p95 to 100ms, MCP 5xx to 5%, worker failures to 10%, retries to one per second, and oldest queue age to five minutes. Rate-limit store errors alert at critical severity when `outcome="error"` remains non-zero for ten minutes, because a default fail-open limiter may no longer enforce quotas. A rejected secret reload alerts after 15 minutes, and a loaded credential with less than 5% of its lifetime left after five. The share fits a certificate of months and a token of one hour, which a fixed number of days does not. A data key alerts at an age of 100 days, a step of its rotation 24 hours past its due time, and a row or data key that does not open after 15 minutes at critical severity. A root key alerts at an age of 365 days, and a failing `identity_provider_probe` after ten minutes. A background loop alerts when its last success is older than three of its intervals plus five minutes. The five minutes cover the time between two scrapes for loops that run every few seconds. Treat these as product templates and test changes with `promtool check rules`.

The worker's maintenance run alerts after 50 hours without a success, and the maintenance CronJob after two schedules plus two hours. Both wait another hour. A failed purge alerts after 15 minutes when no retry succeeded. The CronJob alerts need kube-state-metrics with `honorLabels: true`, so that `namespace` is the namespace of the CronJob. They look only at namespaces where Prometheus scrapes a Baukit product, at CronJobs whose name ends in `-maintenance`.

Every alert's `runbook_url` is written as `RUNBOOK_BASE_URL/<slug>` in the rule file. The chart requires `runbookBaseUrl` and replaces the token in both the `PrometheusRule` and the alert-rule ConfigMap, so a render without it fails. Baukit's runbooks live in [`docs/runbooks/app/`](../../docs/runbooks/app/), one `<slug>.md` per alert; point `runbookBaseUrl` at that directory in the Baukit release you deploy, or at a copy you maintain. Heartbeat monitoring is kube-prometheus-stack's `Watchdog` alert; this pack ships no heartbeat of its own.

## Lint contract

Run:

```sh
python3 deploy/observability/lint/check-metric-names.py
```

The standard-library-only linter reads dashboard expressions and Prometheus rule files. It rejects metric names outside telemetry spec section 2 (apart from Prometheus's `up`, the six `kube_cronjob_*` metrics of section 2.24 and locally defined recording rules), the forbidden plural HTTP duration name, Loki selectors using `service_name`, and stored status-class matchers such as `status=~"2xx"`. CI runs the same command; adding a metric requires updating the telemetry specification first and then its single `SPEC_METRICS` list in the linter.

Products run the same file from a Baukit checkout and pass their own layout and metric names:

```sh
python3 path/to/baukit/deploy/observability/lint/check-metric-names.py \
  --observability-root deploy/observability \
  --allowlist deploy/observability/product-metrics.txt \
  --rules deploy/prometheus/alerts.yml
```

`--observability-root` names the directory that holds `dashboards/`, `alerts/`, `rules/`, and `recording-rules/`; without it the linter checks Baukit's own pack. `--allowlist` names a text file with one product metric per line. Append `histogram` to a name to also allow its `_bucket`, `_count`, and `_sum` series, and use `#` for comments. Baukit's metric names stay allowed, so the file lists only product names. `--rules` adds a rule file outside the root and can repeat.

The linter also checks runbooks and unused metrics when asked. With `--runbooks DIR`, every alert in `alerts/`, `rules/`, `recording-rules/`, `loki-rules/` and the `--rules` files needs a `runbook_url` that names a file in the repository: `RUNBOOK_BASE_URL/<slug>` resolves to `<slug>.md` in `DIR`, and a relative path such as `docs/runbooks/api-high-error-ratio.md` resolves against `--repo-root` (default: the working directory). A URL to another site fails, because a runbook that lives elsewhere can vanish without the gate noticing. With `--require-used`, every product metric in the allowlist must appear in at least one dashboard query or rule expression; a metric nobody charts or alerts on is dead weight on the scrape. Baukit's gate passes `--runbooks docs/runbooks/app` for this pack and `--runbooks docs/runbooks/platform --require-used` for the platform pack, and the product quality gate passes `--runbooks docs/runbooks --require-used`. Write a runbook with the same headings as the existing ones (meaning, impact, first checks, fix) before you add an alert.

The linter exits 0 on success, 1 on lint problems, and 2 when the root is missing or the allowlist has an invalid, duplicate, or malformed entry. Its tests run with:

```sh
python3 -m unittest discover -s deploy/observability/lint -p 'test_*.py'
```

## Live verification harness

`verify/verify-observability.sh` checks a running product without embedding its build or startup logic. Its one argument is the product's normalized environment-variable prefix. Settings are then read as `<PREFIX>_VERIFY_*`, allowing the same script to be used unchanged by every product.

Required settings are `LOG_FILES` (colon-delimited runtime log paths) and `FORBIDDEN_VALUES_FILE` (one non-empty secret or sensitive literal per line). The API defaults to `http://127.0.0.1:18080` with ops on `:19090`; set `WORKER_OPS_URL` when a worker is present. `KNOWN_GAPS_FILE` is optional and contains one unresolved metric per line with `#` comments allowed. It is an exact allowlist: verification fails for both a new gap and a fixed gap that was not removed from the file. The dashboard covers every Baukit crate, so list the metrics of the crates your product does not use, such as `mcp_tool_calls_total` without an MCP server. Some metrics appear only after an event: `baukit_assertion_failures_total` when an assertion fails, `panics_total` when the code panics, `baukit_feature_flag_evaluations_total` when a flag is read, and `maintenance_purges_total` and `maintenance_deleted_rows_total` after the first purge. List them too unless the run triggers the event. The `kube_cronjob_*` metrics come from the cluster and need no entry.

```sh
MY_PRODUCT_VERIFY_API_PUBLIC_URL=http://127.0.0.1:18080 \
MY_PRODUCT_VERIFY_API_OPS_URL=http://127.0.0.1:19090 \
MY_PRODUCT_VERIFY_WORKER_OPS_URL=http://127.0.0.1:19091 \
MY_PRODUCT_VERIFY_LOG_FILES="$tmp/api.log:$tmp/worker.log" \
MY_PRODUCT_VERIFY_FORBIDDEN_VALUES_FILE="$tmp/forbidden-values" \
MY_PRODUCT_VERIFY_KNOWN_GAPS_FILE="$PWD/deploy/known-observability-gaps.txt" \
deploy/observability/verify/verify-observability.sh MY_PRODUCT
```

The harness lints expressions, checks all rule files with local `promtool` or a pinned Prometheus container, waits for health and readiness, asserts that public `/metrics` is exactly 404, scrapes every configured private ops listener, searches the supplied logs for every forbidden literal, and resolves all dashboard/alert metric references against the union of live scrapes and local recording rules. The caller owns product startup and teardown so Compose, host-process, and Kubernetes consumers can share the same verifier.

`verify/check-observability-metrics.py` can be called directly with repeated `--metrics process=path` arguments and repeated `--known-gap` or `--known-gap-file` options. `verify/known-gaps.example.txt` documents the allowlist format.
