# Kyverno

This base installs Kyverno chart `3.10.0` (Kyverno `v1.20.0`) in the `kyverno` namespace. Policies
live in the separate `kyverno-policies` base, and the ServiceMonitors and Policy Reporter chart `3.11.2`
in `kyverno-monitoring`.

Kyverno 1.20 no longer executes the legacy `kyverno.io` policy types (`ClusterPolicy`, `Policy`,
legacy `PolicyException`). The chart refuses to install or upgrade while such objects exist, so the
old `policies.yaml` is gone and its three policies now live in `kyverno-policies` as
`ValidatingPolicy` objects. Flux prunes the old `ClusterPolicy` objects before the upgrade runs.

Settings that matter:

- one replica per controller, each with a PodDisruptionBudget of `maxUnavailable: 1`. A single
  replica still drains, and a multi-replica overlay keeps all but one pod up.
- the admission controller runs as `platform-critical`, the other controllers and Policy Reporter
  as `platform-standard`. The chart has no priority key for its hook Jobs and test Pods, so a
  `postRenderers` patch sets `platform-standard` on them.
- no ServiceMonitors on first install. The release reads the optional `kyverno-monitoring-values`
  ConfigMap, which `kyverno-monitoring` ships to turn on the ServiceMonitors for the admission,
  background, cleanup and reports controllers.
- `PolicyException` objects are accepted only in the `kyverno` namespace, which tenants cannot write.
- the background controller repeats generating and mutating policies every 10 minutes
  (`BACKGROUND_SCAN_INTERVAL`, one hour by default). `resync-database-credentials` uses that run to
  copy a database password again whose rotation Kyverno missed.
- the admission webhook timeout is 5 seconds (`--webhookTimeout=5`).
- `background-scan-rbac.yaml` lets the reports controller read the RBAC, Traefik, Flagger and
  ServiceMonitor kinds that background policies match. Kyverno checks these rights when a policy
  changes and not when a role does (`pkg/controllers/policystatus/controller.go`), so a role that a
  later base installs would leave the policy not ready. It grants no access to Secrets.
- the reports controller has 192Mi. Its background scan compiles every matching `ValidatingPolicy`
  and its exceptions again for each resource it scans (`ScanResource` in Kyverno's
  `pkg/controllers/report/utils/scanner.go`), and two workers do that at once. A heap profile showed
  93% of its allocations there, with a live heap near 40 MiB. Kyverno sets `GOMEMLIMIT` to 0.9 of the
  container limit (`--autoMemLimitRatio`), so at 144Mi the GC ran thousands of times a minute and
  spikes still hit the limit. The platform e2e suites peak at 141 MiB with 192Mi.
- the admission controller has 448Mi and shows about 400 MiB in the e2e memory peaks. That is
  Kyverno's `GOMEMLIMIT` (0.9 of the limit) at work, not need: the GC lets the heap grow to the soft
  limit. A heap profile under eight parallel suites showed a live heap of 146-175 MiB and 60 GCs in
  13 minutes. About 114 MiB of it is the compiled `ValidatingPolicy` set, which the reconciler builds
  once per policy change (`pkg/cel/policies/vpol/engine/reconciler.go`), each with its own base CEL
  environment. `resource.List` goes to the API server uncached (`pkg/cel/libs/context.go`) and
  allocated 35 MiB in the whole run; the image verification cache held under 2 MiB. Raise the limit
  only when the live heap, not the working set, nears the soft limit.
- the admission and reports controllers may open HTTPS connections to the internet. Both fetch
  image signatures for `verify-baukit-images`, at admission and in background scans.
- webhooks skip `kube-system`, `flux-system` and `kyverno`, so a broken policy cannot block the
  controllers that would repair it.

Install this base right after the foundation and before `kyverno-policies`, which needs the CRDs it
brings. Every workload except the foundation comes after `kyverno-policies`, so Kyverno admits it.
Kyverno itself must not wait for the monitoring CRDs, which is why the monitoring parts live in
`kyverno-monitoring`, ordered after both `kyverno-policies` and the observability stack.
