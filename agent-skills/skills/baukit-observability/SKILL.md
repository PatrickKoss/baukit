---
name: baukit-observability
description: Connect a Baukit product to the shared Grafana dashboard, Prometheus recording rules, and alert rules while enforcing the telemetry metric, label, log, and trace contracts. Use when onboarding a service to shared monitoring, changing dashboards or alerts, or adding telemetry instrumentation.
---

# Wire shared observability

Use the observability pack from the same Baukit release train as the product. Never invent metric names or labels.

## Import the shared pack

1. Read and follow `<baukit>/deploy/observability/README.md` as the import runbook; do not reproduce its assets by hand.
2. Provision or import `dashboards/baukit-service-overview.json` and bind its Prometheus and Loki datasource variables.
3. Mount both `recording-rules/*.rules.yml` and `alerts/*.rules.yml` in Prometheus. Load recording rules before interpreting dependent alerts.
4. Review the product SLO and all supplied thresholds together, set the chart's required `runbookBaseUrl` to the directory that holds the `docs/runbooks/app/<slug>.md` runbooks, and configure the receiver to detect absence of kube-prometheus-stack's `Watchdog` before production routing.

## Add product dashboards and rules

1. Name product metrics with the product prefix and list them in `deploy/observability/product-metrics.txt`, one
   per line, with ` histogram` after the name of a histogram. CI and the strict gate's `metric-names` step
   check every query against that file and the Baukit metrics. Give each histogram its buckets with
   `TelemetryBuilder::histogram_buckets` in every process that records it. Without them it is a summary and
   an alert on `_bucket` never fires.
2. Put dashboards in `deploy/observability/dashboards/` and rules in `deploy/observability/rules/`. Each alert
   needs a runbook in `docs/runbooks/`.
3. Check them from the product root:

   ```sh
   baukit check observability runbooks operability
   ```

4. These files are checked in, not loaded. Baukit's platform reads `PrometheusRule` objects only from namespaces
   with the label `app.kubernetes.io/part-of: baukit-platform`, and a product's Flux may not create them. Give
   the rule files to the platform operator, who adds them to the platform repository as a `PrometheusRule` and
   the dashboards as ConfigMaps. Say in your report whether that happened: until then no product alert fires.
   On another cluster, read the `ruleSelector` and `ruleNamespaceSelector` of its Prometheus first.
5. Prove it on the cluster: the rule group shows under `/api/v1/rules` of Prometheus, and the metric has a
   series there.

## Enforce telemetry conformance

Read `<baukit>/docs/platform/telemetry-spec.md` before changing instrumentation. Use its exact section 2 metric names, types, labels, and buckets. In particular:

- Keep HTTP metrics owned and recorded exactly once by `baukit-http`; route labels are matched templates, status labels are raw numeric strings, and method/label values are bounded.
- Keep Loki labels limited to `service`, `environment`, `namespace`, and `level`; trace IDs, request IDs, product data, and sensitive values remain structured fields, not labels.
- Let the collector add Kubernetes resource attributes. Do not add unbounded user, URL, payload, token, email, error-message, trace, or request identifiers to metric labels.
- Treat a genuinely new shared metric as a contract change: update the telemetry specification and the observability linter in the Baukit release train before using it. Product-owned domain metrics still use a product prefix and bounded labels.

Keep or extend the generated backend conformance test so it scrapes metrics and calls `baukit_test::assert_metrics_conformance(..., true)`. Run it from the product root:

```sh
(cd backend && cargo test --test integration conformance)
```

## Lint and validate the pack

Run in a baukit worktree after you change the shared pack or the telemetry contract. In a product, use the commands of the previous section:

```sh
python3 deploy/observability/lint/check-metric-names.py
promtool check rules deploy/observability/recording-rules/*.rules.yml
promtool check rules deploy/observability/alerts/*.rules.yml
```

The Baukit linter rejects unknown or pluralized HTTP metrics, `service_name` Loki selectors, and stored status-class labels. For product dashboards, pass `--observability-root` and an `--allowlist` file of product metric names instead of editing the linter; the generated `docs/observability-lint.md` shows the call. Also run the product backend tests and validate the imported dashboard and rules in staging before enabling notifications.
