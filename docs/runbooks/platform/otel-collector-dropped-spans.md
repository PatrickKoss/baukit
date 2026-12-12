# BaukitOtelCollectorDroppedSpans

## Meaning

The OTel Collector's exporter to Tempo dropped spans. `reason="send_failed"` means Tempo rejected
the spans or stayed unreachable until the exporter's retries ran out. `reason="enqueue_failed"`
means the exporter's sending queue was full.

## Impact

The dropped spans never reach Tempo. Traces from that window are missing or lack spans.

## First checks

The alert's own signal first:

```promql triage id=failed-spans expect="> 0"
sum by (namespace, pod, exporter) (increase(otelcol_exporter_send_failed_spans[10m]))
```

```bash
kubectl -n observability logs deployment/otel-collector --since=15m | grep -i -E 'export|retry|queue'
kubectl -n observability get pods -l app.kubernetes.io/name=tempo -o wide
kubectl -n observability logs statefulset/tempo --since=15m | grep -i -E 'error|limit'
```

```promql
sum by (pod, exporter) (rate(otelcol_exporter_send_failed_spans[5m]))
otelcol_exporter_queue_size / otelcol_exporter_queue_capacity
```

## Fix

- Tempo is down or restarting: fix Tempo first; the collector recovers on its own.
- Tempo rejects spans for ingestion limits: its log names the limit; raise it in `tempo.yaml`.
- Network: NetworkPolicy `allow-otel-collector` must allow egress to Tempo on 4317, and
  `allow-tempo` ingress from the collector.

## Escalation

Escalate to the platform owner if spans are dropped for more than 30 minutes.
