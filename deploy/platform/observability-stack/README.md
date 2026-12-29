# Observability stack base

This Flux-native base installs a deliberately non-HA observability stack in the
`observability` namespace, which enforces Pod Security `restricted`. Node-exporter
and Alloy need host access, so they run in the privileged `observability-agents`
namespace:

- kube-prometheus-stack 93.3.1: Prometheus Operator, one Prometheus, one
  Alertmanager, Grafana, kube-state-metrics, and node-exporter;
- Loki 21.3.1 in monolithic mode with one filesystem-backed replica;
- Tempo 3.2.1 (Tempo 3.1.1) in monolithic mode with one filesystem-backed replica and OTLP
  receivers that only the collector reaches;
- the OpenTelemetry Collector contrib 0.167.0 as one Deployment (`otel-collector.yaml`) that
  receives the applications' OTLP traces, tail-samples them and sends them to Tempo;
- Alloy 1.16.0 as a DaemonSet that sends Kubernetes pod logs and the k3s API server
  audit log (`{service="kube-audit"}`, written by `deploy/platform/k3s/audit-policy.yaml`) to Loki;
- the existing `deploy/observability` chart as dashboards, recording rules, and
  alert content; and
- the `deploy/observability-platform` chart with alerts, recording rules and
  dashboards for the platform components. Its `runbookBaseUrl` value sets the
  prefix of every alert's `runbook_url`.

The starting retention budgets are visible once in each component's
HelmRelease: 30 days for metrics, 14 days for logs, and 7 days for traces. PVCs
use the cluster's default StorageClass so this base works with K3s `local-path`
and with an overlay-selected CSI default. Requests and limits are modest
single-node starting points; the local overlay may shrink them after measuring
the complete stack.

## Overlay contract

An overlay **must** provide all of the following:

1. A `source.toolkit.fluxcd.io/v1` `GitRepository` named `baukit` in
   `flux-system`. It must point at this repository at the release-train tag the
   cluster has selected. The `baukit-observability` and
   `baukit-platform-observability` HelmReleases resolve `./deploy/observability`
   and `./deploy/observability-platform` from that source.
2. A Secret named `grafana-admin` in `observability`, with `admin-user` and
   `admin-password` keys. Grafana anonymous access, ingress, TLS, and any
   external URL are also overlay decisions; this base enables no ingress.
3. A Secret named `alertmanager-routing` in `observability` with an
   `alertmanager.yaml` key. Start from `alertmanager/alertmanager.example.yaml`:
   routes by `severity` and `component`, Watchdog first to an external
   heartbeat receiver, and the two inhibit rules (critical inhibits warning
   for the same `alertname` and `namespace`, and `InfoInhibitor`). The base
   mounts this Secret into the Alertmanager pod, so without it the pod stays
   in `ContainerCreating` with `secret "alertmanager-routing" not found`, no
   Watchdog reaches the heartbeat, and the external dead man's switch fires.
   The mount matters because Prometheus Operator (seen with v0.93.1) does not fail on a
   missing config Secret: it logs `config secret not found, using default
   Alertmanager configuration` and starts with a config that drops every
   alert. `lint/check_alertmanager_config.py` checks the example and every
   overlay Secret. A webhook URL on `*.svc.cluster.local` must name a Service
   that the same overlay renders. The local overlay routes every receiver to
   `alert-sink` in `observability`, which logs each notification as one JSON
   line on stdout, so local alerts land in Loki, and serves the last 500 on
   `GET /alerts`.
4. Storage sizing and a StorageClass appropriate to the node. The defaults are
   30 Gi for Prometheus, 20 Gi for Loki, 10 Gi for Tempo, and 1 Gi for
   Alertmanager. The overlay owns backup/recovery expectations for these
node-local PVCs.

The Loki and Tempo HelmReleases depend on `kube-prometheus-stack` because both
emit ServiceMonitors. This ordering ensures the Prometheus Operator CRDs exist
before Helm submits those resources; Alloy then depends on Loki, and the Baukit
content release depends on the Prometheus stack.
5. A ConfigMap named `observability-cluster` in `observability-agents`, with an
   `environment` key whose value is the cluster's bounded environment identity
   (`local`, `testing`, or `production`). Alloy applies it to every log stream.

No domain, e-mail address, token, credential, bucket, endpoint, or user identity
is stored in this base.

## Priority

Every pod in this base runs as `platform-standard`: Prometheus, Alertmanager,
the operator and its admission Jobs, Grafana, kube-state-metrics,
node-exporter, Alloy, Loki and Tempo. The base admits kured to Prometheus on
9090 for its pre-reboot alert check.

## Alert routing

Alertmanager is the single sink for three sources:

- Prometheus rules from kube-prometheus-stack and both baukit packs.
- Loki ruler rules from `deploy/observability-platform/loki-rules/`. The pack
  renders them into ConfigMap `baukit-platform-observability-loki-rules`, which
  Loki mounts as the rule directory of tenant `fake`. Loki does not start until
  that ConfigMap exists.
- Flux events. `flux-notifications.yaml` holds a `Provider` of type
  `alertmanager` and an `Alert` for error events from every Kustomization,
  GitRepository, HelmRelease, OCIRepository and HelmRepository namespace.
  `check_alertmanager_config.py` fails when a namespace with such an object has
  no wildcard eventSource for its kind, either in `flux-system/flux-errors` or
  in an Alert in that namespace, which is how a tenant covers its own objects.
  Flux sends them with
  `severity="error"` and `component="flux"`. The lifecycle installs Flux's
  notification-controller (`platform-up.sh` adds it to `--components`;
  `flux bootstrap` installs it by default).

## Storage limits

Every store has a time retention and a cap sized to its PVC. An overlay that
changes a PVC size changes the matching cap in the same patch.

Prometheus deletes blocks by size once `retentionSize` is reached, so it never
fills its PVC. `retentionSize` is about 85% of the PVC in Prometheus base-2
units: `25GB` for the 30 Gi base, `1740MB` for the 2 Gi local overlay.
`deploy/platform/lint/check_retention_size.py` builds every base and overlay in
`validate.sh` and fails when `retentionSize` is missing or above 90% of the PVC.
`BaukitPrometheusStorageNearRetentionSize` fires at 90% of `retentionSize`.

Loki and Tempo have no size-based retention. Their caps are time retention plus
bounded working space. `KubePersistentVolumeFillingUp` from the
kube-prometheus-stack defaults fires as a warning above 85% used when the volume
will fill within four days, and as critical above 97% used.
`deploy/observability-platform/tests/kubernetes-storage.test.yml` tests that
upstream rule, and `deploy/platform/lint/check_upstream_rules.py` fails when the
rendered chart's rule drifts from the copy the test loads.

Loki deletes chunks older than `retention_period` (336h base, 48h local)
through the compactor: `retention_enabled: true`, delete requests in the object
store, and the working directory `/var/loki/compactor` on the PVC. The 20 Gi
base fits 14 days while stored chunks and index average below 17 GiB / 14 days
= 1.2 GiB per day, about 14 KiB/s after compression. The local overlay writes
chunks to RustFS, so its 2 Gi Loki PVC holds only the WAL, the TSDB index cache
and the compactor working directory. Its 48 hours of chunks share the RustFS
PVC with the Barman backups.

Tempo deletes blocks older than `block_retention` (168h base, 48h local). The
live-store cuts a block at `live_store.max_block_bytes` (256 MiB base, 64 MiB
local) and the backend worker stops growing a block at
`backend_worker.compaction.max_block_bytes` (1 GiB base, 200 MiB local), so a
compaction needs at most twice that as transient space. On the 10 Gi base that
leaves 10 GiB - 2 x 1 GiB - 2 x 256 MiB = 7.5 GiB for blocks, which fits 7 days
below 1.07 GiB per day (about 12.7 KiB/s). On the 2 Gi local PVC it leaves
2048 - 400 - 128 = 1520 MiB, which fits 48 hours below 760 MiB per day (about
9 KiB/s). `local-footprint.md` records no log or trace ingest rates, so these
are budgets, not measurements.

## Prometheus memory

`prometheusSpec.runtime.goGC` is 50, where Prometheus defaults to 75. The garbage
collector then runs when the heap has grown by half, so the peak is lower and the
CPU time a little higher. The operator writes the value into the configuration and
Prometheus reloads it, but the memory in use stays where it was until the pod
restarts. After a change of `goGC`, restart it once and read the memory after that:

```sh
kubectl -n observability delete pod -l app.kubernetes.io/name=prometheus
```

Prometheus replays its WAL before it is ready, and scrapes nothing until then.

## Agent access

`make observe-forward` (`deploy/platform/observe-forward.sh`) port-forwards Prometheus, Alertmanager,
Loki, Tempo and Grafana to localhost and prints the environment that `baukit observe` and
mcp-grafana read. Grafana access uses the service account `baukit-agent` with the Viewer role. The
script creates it through Grafana's admin API with the `grafana-admin` credentials and stores its
token in Secret `observability/grafana-agent-viewer` (key `token`). Grafana keeps its database on an
emptyDir, so the script checks the stored token on each start and mints a new one when Grafana
rejects it. `platform-up.sh up` runs `observe-forward.sh provision` once the platform is Ready. The
e2e suite `tests/observe-access` checks that the Viewer token reads and that Grafana refuses an
annotation and a dashboard write with 403. [The triage guide](../../../docs/guide/triage.md#reach-the-platform-stack)
covers mcp-grafana as the optional route.

## Dropped series

K3s serves the metrics of the API server, etcd and the scheduler on the kubelet endpoint too. The
kubelet ServiceMonitor drops `aggregator_*`, `apiextensions_*`, `apiserver_*`, `etcd_*`,
`scheduler_*`, `watch_cache_*` and `workqueue_*`, because the `apiserver` job stores them already. A
query of your own on one of them needs `job="apiserver"`.

The apiserver ServiceMonitor drops the `_bucket` series of
`apiserver_request_body_size`, `apiserver_response_sizes`, `apiserver_storage_list`,
`apiserver_watch_cache_initialization`, `apiserver_watch_cache_read_wait`,
`apiserver_watch_events_dispatch`, `apiserver_watch_list` and `etcd_request_duration`. The Kyverno
ServiceMonitors in `kyverno-monitoring` drop the buckets of
`kyverno_validating_policy_execution_duration`. No rule, alert or dashboard reads these buckets, and
the `_sum` and `_count` series stay, so a rate or a mean still works; a quantile does not.

`deploy/platform/lint/check_dropped_series.py` runs in `validate.sh`. It collects every
`metricRelabelings` drop by `__name__` from the stack values and the Kyverno monitoring values, then
fails when a metric name in the rendered charts or in `deploy/`, `templates/` or `docs/` matches
one. For the kubelet drop it fails only on a query whose `job` matcher takes the kubelet without the
apiserver. To read a dropped bucket again, remove it from the drop regex in the same change.

## Signal ownership

There is one owner per signal. Alloy collects **logs only** from the K3s
container log files and writes them to Loki. Prometheus discovers
ServiceMonitors/PodMonitors and scrapes metrics directly. Applications send
traces to the collector at
`http://otel-collector.observability.svc.cluster.local:4317` (OTLP gRPC) or port `4318`
(OTLP HTTP). Do not point application metrics or traces at the DaemonSet.

The Alloy pipeline promotes only the bounded Loki labels allowed by the Baukit
telemetry contract: `service`, `environment`, `namespace`, and `level`.
`service` is derived from Baukit workload labels, `environment` comes from the
overlay-owned ConfigMap, and deployed JSON logs supply `level`. Trace IDs and
request IDs remain fields in the log body.

## Tail sampling

The collector runs `memory_limiter`, `tail_sampling` and `batch`, then exports
to Tempo on 4317. NetworkPolicy `allow-otel-collector` admits OTLP from tenant
namespaces and the Prometheus scrape on 8888 and 8889, and `allow-tempo` admits OTLP
only from the collector, so no service skips the sampler. The policies follow
the sampling contract in `docs/adr/0029-observability-contract.md`: keep every
trace with an error span or longer than 1s, keep every trace whose
`deployment.environment.name` is `local`, `testing` or `staging`, and in
`production` keep 25% of the traces with a `baukit.protocol` span event and
10% of the rest. The collector decides 10s after a trace's first span, so it
needs every span of a trace in one replica. `lint/check_collector_replicas.py`
runs in `validate.sh` and fails when a base or overlay gives a collector with
`tail_sampling` a second replica, a rolling update or an autoscaler. A second
replica needs a trace-ID-aware load balancer in front, and a change of that check.

The collector exports its own metrics on 8888 through a PodMonitor.
`BaukitOtelCollectorRefusedSpans` fires when the receiver refuses spans
(usually `memory_limiter` at 80% of the 512Mi limit), and
`BaukitOtelCollectorDroppedSpans` when the Tempo exporter gives up on spans
after its retries or because its queue is full.

## Service graph

The second configuration file, `service-graph.yaml`, counts the calls between workloads before tail
sampling, so a call whose trace is dropped still counts. The `service_graph` connector pairs the
`client` span of a call with the `server` span of its answer. Prometheus scrapes the result on 8889:

```text
traces_service_graph_request_total{client="shop/worker", server="billing/api", connection_type="", failed="false"}
```

| Label | Value |
|---|---|
| `client` | `<namespace>/<deployment>`, `<namespace>/other` for a pod without a Deployment, or `user` for a request whose caller sent no trace |
| `server` | the same form for a callee that sends spans. Otherwise the `server.address` of the caller's `egress.request` span, or `unknown` |
| `connection_type` | empty when both spans arrived, `virtual_node` when one did |
| `failed` | `true` when one of the spans has an error |

- **Names.** `client`, and `server` with an empty `connection_type`, come from the Kubernetes API
  through the address of the pod that sent the span. What a pod claims in `service.name` or `k8s.*`
  is deleted first. `-primary` is cut off, so Flagger's primary and canary
  are one node. A span from an address that belongs to no known pod, such as one from a pod on the
  host network, gives no arrow.
- **Hosts.** A `server` with `connection_type="virtual_node"` is what the calling pod reported, not a
  proven callee. An honest pod with `baukit-egress` reports only hosts the operator listed, or
  `user-chosen`. A span with another name than `egress.request` can hold a host that a user typed, so
  its callee is `unknown`. A compromised pod can send an `egress.request` span with an invented host.
  Its arrows still carry its own name as `client`.
- **Limits.** The connector keeps at most 10000 open calls for 15s and forgets a series after 15
  minutes without a call. The PodMonitor `service-graph` drops the latency histograms, and a scrape
  with more than 2000 series fails.

**When one pod invents more hosts than the limit,** Prometheus rejects the whole scrape and records no
calls of any pod until the count falls. `BaukitPlatformTargetDown` fires after 10 minutes with the job
`observability/service-graph`, and the target's `lastError` is `sample limit exceeded`. The collector
still serves the series, so count them per caller:

```sh
kubectl -n observability port-forward deploy/otel-collector 8889:8889 &
curl -s http://127.0.0.1:8889/metrics | grep '^traces_service_graph_request_total{' \
  | grep -o 'client="[^"]*"' | sort | uniq -c | sort -rn | head
```

The first line names the Deployment. Treat its pods as compromised until you know why they report
those hosts. The arrows come back 15 minutes after the pods stop.

**The connector is alpha.** Its metric, labels and settings may change in any collector release.
What breaks then is the observed part of the platform map: calls between apps stop appearing as seen.
Traces, sampling, alerts and the declared map don't read this metric. `lint/check_service_graph.py`
runs in `validate.sh` and fails when the collector's version differs from the one the connector was
read against. After an image bump, read the connector's changelog, run
`python3 deploy/platform/e2e/service_graph.py`, which needs Docker, and then set `READ_AGAINST`.

To switch it off, remove the second `--config` argument in the overlay of `observability-stack` and
the PodMonitor in the overlay of `observability-monitors`. `config.yaml` works without the other file.

```yaml
# overlay of observability-stack
patches:
  - target:
      kind: Deployment
      name: otel-collector
    patch: |-
      - op: test
        path: /spec/template/spec/containers/0/args/1
        value: --config=/etc/otelcol-contrib/service-graph.yaml
      - op: remove
        path: /spec/template/spec/containers/0/args/1
---
# overlay of observability-monitors
patches:
  - patch: |-
      $patch: delete
      apiVersion: monitoring.coreos.com/v1
      kind: PodMonitor
      metadata:
        name: service-graph
        namespace: observability
```

## Object-storage switch

The publishable Loki and Tempo bases start on filesystem storage. Moving either
to S3 is an overlay operation because bucket names, endpoints, regions, and
credentials carry deployment identity. Supply credentials through SOPS-managed
Secrets and environment references, never inline values.

The local Loki overlay uses RustFS 1.0.1, bucket `baukit-local`, region
`us-east-1`, and path-style addressing. Runtime credentials come from
`rustfs-root` in `observability` through environment expansion. This schema is
for a fresh disposable cluster. Recreate the integration harness when switching
its storage; persistent overlays must preserve existing schema periods.

For Loki, patch `loki.storage`, add the credential Secret through
`singleBinary.extraEnvFrom`, enable environment expansion, and append a
future-dated `loki.schemaConfig.configs` period whose `object_store` is `s3`.
Never rewrite a schema period that has already stored data. For Tempo, patch
`tempo.storage.trace` from `backend: local` to `backend: s3`, reference the
credential Secret through `tempo.extraEnvFrom`, and preserve the 168-hour
retention budget unless an explicit capacity review changes it.

This base deliberately leaves out Mimir, Thanos, HA replicas, remote storage,
public ingress, authentication policy, notification integrations, synthetic
checks, and a highly available collector.

## Validation

From the repository root:

```sh
kustomize build deploy/platform/observability-stack
python3 deploy/observability/lint/check-metric-names.py
helm lint deploy/observability
```

The platform validation harness additionally templates each pinned upstream
chart with the inline HelmRelease values and validates the built base with
`kubeconform -strict -ignore-missing-schemas`.
