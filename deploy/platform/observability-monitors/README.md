# Observability monitors

The PodMonitors and ServiceMonitors of the observability stack's own workloads. The
kube-prometheus-stack HelmRelease in `observability-stack` installs the prometheus-operator CRDs, so
a monitor in that base fails the Flux dry-run before the chart is installed. This base holds them
instead, and each flavor applies it in a Kustomization that depends on the observability one.

- `otel-collector` scrapes the collector's `metrics` port.
- `service-graph` scrapes the calls between workloads from the collector's `service-graph` port and
  keeps only `traces_service_graph_request_total`, at most 2000 series.

`deploy/platform/lint/check_monitor_order.py` fails when `observability-stack` renders a monitor
object.
