# Observability monitors

The PodMonitors and ServiceMonitors of the observability stack's own workloads. The
kube-prometheus-stack HelmRelease in `observability-stack` installs the prometheus-operator CRDs, so
a monitor in that base fails the Flux dry-run before the chart is installed. This base holds them
instead, and each flavor applies it in a Kustomization that depends on the observability one.

- `otel-collector` scrapes the collector's `metrics` port.

`deploy/platform/lint/check_monitor_order.py` fails when `observability-stack` renders a monitor
object.
