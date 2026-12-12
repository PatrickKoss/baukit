# BaukitOtelCollectorRefusedSpans

## Meaning

The OTel Collector's OTLP receiver refused spans. The usual cause is `memory_limiter`: the
collector's heap passed 80% of its 512Mi limit, so it refuses new spans until memory falls.

## Impact

The services' OTLP exporters retry refused batches and then drop them. Traces from that window
can be missing or incomplete in Tempo.

## First checks

The alert's own signal first:

```promql triage id=refused-spans expect="> 0"
sum by (namespace, pod, receiver) (increase(otelcol_receiver_refused_spans[10m]))
```

```bash
kubectl -n observability logs deployment/otel-collector --since=15m | grep -i -E 'memory|refus'
kubectl -n observability top pod -l app.kubernetes.io/name=otel-collector
```

```promql
sum by (pod, receiver) (rate(otelcol_receiver_refused_spans[5m]))
otelcol_processor_tail_sampling_sampling_traces_on_memory
otelcol_process_memory_rss
```

## Fix

- A traffic spike holds more traces in `tail_sampling` than memory allows: raise the container's
  memory request and limit together in `otel-collector.yaml`, and `GOMEMLIMIT` with them, or lower
  `num_traces`.
- Tempo is slow, so the exporter queue holds spans in memory: see `otel-collector-dropped-spans`.

## Escalation

Escalate to the platform owner if spans are refused for more than 30 minutes.
