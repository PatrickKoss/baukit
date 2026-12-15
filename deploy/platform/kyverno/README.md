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
- the admission webhook timeout is 5 seconds (`--webhookTimeout=5`).
- `background-scan-rbac.yaml` lets the reports controller read the RBAC, Traefik, Flagger,
  ServiceMonitor and cert-manager kinds that background policies match. Kyverno checks these rights when a policy
  changes and not when a role does (`pkg/controllers/policystatus/controller.go`), so a role that a
  later base installs would leave the policy not ready. It grants no access to Secrets.
- the reports controller has 256Mi. A lab cluster with twelve tenants measured a peak of 186 MiB. Its background scan compiles every matching `ValidatingPolicy`
  and its exceptions again for each resource it scans (`ScanResource` in Kyverno's
  `pkg/controllers/report/utils/scanner.go`), and two workers do that at once. A heap profile showed
  93% of its allocations there, with a live heap near 40 MiB.
- the background scan runs every 4 hours instead of every hour. A scan held two cores for minutes on
  the lab cluster. Kyverno scans a resource again when the resource or a policy changes, so the
  timed scan only catches results that depend on other objects, such as a missing NetworkPolicy.
- the admission and reports controllers run with `GODEBUG=memprofilerate=0`. Go's heap profiler keeps
  one entry for each allocating call stack and never drops one. On a cluster with twelve tenants that
  table grew to 80 MiB in 11 hours. It counts toward `GOMEMLIMIT`, so the GC ran up to 2600 times a
  minute and the reports controller was OOMKilled every 8 to 10 hours. The `admission` e2e suite fails
  when the table exists. Without the profiler a `pprof` heap profile is empty.
- both set `GOMEMLIMIT` to 0.8 of the container limit (`--autoMemLimitRatio`, 0.9 by default), which
  leaves a fifth of the limit for spikes.
- the admission controller has 448Mi, and its working set sits near the soft limit. That is
  `GOMEMLIMIT` at work, not need: the GC lets the heap grow to the soft limit. A heap profile under eight parallel suites showed a live heap of 146-175 MiB and 60 GCs in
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
