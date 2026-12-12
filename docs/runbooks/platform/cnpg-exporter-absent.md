# BaukitCnpgExporterAbsent

## Meaning

A pod that a CNPG `Cluster` owns has existed for 10 minutes without a `cnpg_collector_up` series in
Prometheus. Either the instance manager's metrics endpoint does not answer, or nothing scrapes it.

## Impact

Every other PostgreSQL alert for this instance is blind, except the volume alerts on
capacity-enforcing storage classes, which read the kubelet.

## First checks

The alert's own signal first:

```promql triage id=pods-without-collector
max by (namespace, pod) (kube_pod_info{created_by_kind="Cluster"})
unless on (namespace, pod)
cnpg_collector_up
```

```bash
kubectl -n <namespace> get pod <pod> -o wide
kubectl -n <namespace> get podmonitor
kubectl -n <namespace> get networkpolicy -o yaml | grep -B2 -A8 9187
```

```promql
up{namespace="<namespace>", pod="<pod>"}
```

In the Prometheus UI, check whether the pod shows up under Status, Targets.

## Fix

- No PodMonitor: a dedicated product cluster needs the one in its `postgres-dedicated` component.
- The NetworkPolicy blocks port 9187 from the Prometheus pods: allow it.
- The pod is in `CrashLoopBackOff`: follow `cnpg-instance-not-ready`.

## Escalation

Page the platform owner if the scrape cannot be restored within the hour.
