#!/usr/bin/env bash
# A generated backend built with the trace-validation feature, for the postgres-failover and
# node-drain suites. The secret-reload suite runs its API image without the traces. See deploy/platform/e2e/README.md.
#
#   trace-fixture.sh build STATE_DIR
#   trace-fixture.sh import CLUSTER
#   trace-fixture.sh database NAMESPACE NAME [INSTANCES]
#   trace-fixture.sh values RELEASE DATABASE
#   trace-fixture.sh install NAMESPACE RELEASE DATABASE
#   trace-fixture.sh traffic NAMESPACE RELEASE ROUNDS
#   trace-fixture.sh evict NAMESPACE RELEASE
#   trace-fixture.sh mark NAMESPACE RELEASE
#   trace-fixture.sh outage-seen NAMESPACE RELEASE
#   trace-fixture.sh collect NAMESPACE RELEASE DATABASE OUT
#   trace-fixture.sh otlp NAMESPACE RELEASE
#   trace-fixture.sh uninstall NAMESPACE RELEASE DATABASE
#
# build generates the product with --backend --worker under STATE_DIR and builds its api, worker and
# migrate images with BAUKIT_TRACE_VALIDATION=1. import loads them into the k3d cluster and removes
# them from Docker. database creates a CNPG cluster, with one instance unless INSTANCES says otherwise and each on its own node, that admits pods labelled
# baukit.dev/e2e-database=NAME. install deploys the product with the baukit-app chart against that
# cluster, with a PVC at BAUKIT_TRACE_DIR, and starts the workload Job (trace_workload.py). traffic
# waits for ROUNDS more finished workload rounds. evict sends the API and worker pods through the
# Eviction API, as a drain does, and waits for their replacements. mark records the last workload
# round before an outage, and outage-seen fails unless a later round failed, so the traffic met the
# outage. collect stops the workload and the product, exports the trace lines PostgreSQL committed,
# copies the trace files out of the PVC into OUT, runs `baukit models trace --collect` and fails
# unless it accepted a JobLease and a SyncPull trace and rejected none. After evict it checks JobLease
# on both sides of the eviction, but SyncPull only up to it: the replacement API process did not see
# the owner's first writes, which SyncPullTrace needs. collect prints the SyncPull files it left out
# and keeps them in OUT/left-out (trace_mid_history.py holds the rule). otlp runs after collect: it
# starts the API again and fails unless a forced-error request's trace reaches Tempo through the OTel
# Collector with its protocol event (otlp_trace.py). Exit status 2 means usage errors.
set -euo pipefail

e2e_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
repo_root=$(cd -- "$e2e_dir/../../.." && pwd)
chart=$repo_root/deploy/chart/baukit-app
product=trace-fixture
image_repository=localhost/baukit-e2e/trace-fixture
image_tag=local
workload_image=python:3.15.3-alpine3.24@sha256:315e3e6a49546e67c43efebfa20a946677288ac700f2361a1726d04ed202a18c
required_models="JobLease SyncPull"
traffic_timeout_seconds=${BAUKIT_E2E_TRACE_TRAFFIC_SECONDS:-300}
stop_timeout_seconds=60
collector_endpoint=http://otel-collector.observability.svc.cluster.local:4317
otlp_timeout_seconds=${BAUKIT_E2E_OTLP_SECONDS:-120}
install_timeout=8m
evict_timeout=3m
database_timeout=8m
mark_dir=${BAUKIT_E2E_ARTIFACTS:-${TMPDIR:-/tmp}/baukit-platform-e2e}/traces

usage() {
  sed -n '5,34p' "$0" | sed 's/^# \{0,1\}//' >&2
  exit 2
}

build() {
  local parent=$1/trace-fixture
  bash "$repo_root/scripts/trace-e2e.sh" backend-fixture "$parent" "$product"
  bash "$repo_root/scripts/trace-e2e.sh" images "$parent/$product" "$image_repository" "$image_tag"
}

import_images() {
  local images=("$image_repository:$image_tag" "$image_repository-worker:$image_tag" "$image_repository-migrate:$image_tag")
  k3d image import -c "$1" "${images[@]}" >/dev/null
  docker image rm "${images[@]}" >/dev/null
}

database() {
  local namespace=$1 name=$2 instances=${3:-1} image node_ip spread='{}'
  ((instances == 1)) ||
    spread='{enablePodAntiAffinity: true, podAntiAffinityType: required, topologyKey: kubernetes.io/hostname}'
  image=$(kubectl -n postgres get cluster postgres-cluster -o jsonpath='{.status.image}')
  [[ -n $image ]] || { printf 'postgres-cluster reports no image in its status\n' >&2; return 1; }
  node_ip=$(kubectl get nodes -l node-role.kubernetes.io/control-plane -o jsonpath='{.items[0].status.addresses[?(@.type=="InternalIP")].address}')
  kubectl -n "$namespace" --as="system:serviceaccount:$namespace:flux-reconciler" apply -f - <<YAML
apiVersion: postgresql.cnpg.io/v1
kind: Cluster
metadata:
  name: $name
spec:
  smartShutdownTimeout: 0
  instances: $instances
  affinity: $spread
  enablePDB: false
  imageName: $image
  enableSuperuserAccess: false
  inheritedMetadata:
    labels:
      app.kubernetes.io/part-of: e2e
      baukit.dev/product: e2e
      baukit.dev/process: postgres
  bootstrap:
    initdb:
      database: app
      owner: app
  ephemeralVolumesSizeLimit:
    shm: 64Mi
    temporaryData: 256Mi
  resources:
    requests: {cpu: 50m, memory: 192Mi, ephemeral-storage: 64Mi}
    limits: {cpu: 300m, memory: 384Mi, ephemeral-storage: 512Mi}
  storage:
    size: 1Gi
---
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata:
  name: $name
spec:
  podSelector:
    matchLabels:
      cnpg.io/cluster: $name
  policyTypes: [Ingress, Egress]
  ingress:
    - from:
        - podSelector:
            matchLabels:
              cnpg.io/cluster: $name
        - podSelector:
            matchLabels:
              baukit.dev/e2e-database: $name
      ports:
        - {protocol: TCP, port: 5432}
    - from:
        - namespaceSelector:
            matchLabels:
              kubernetes.io/metadata.name: cnpg-system
          podSelector:
            matchLabels:
              app.kubernetes.io/name: cloudnative-pg
      ports:
        - {protocol: TCP, port: 5432}
        - {protocol: TCP, port: 8000}
  egress:
    - to:
        - podSelector:
            matchLabels:
              cnpg.io/cluster: $name
      ports:
        - {protocol: TCP, port: 5432}
    - to:
        - ipBlock:
            cidr: $node_ip/32
      ports:
        - {protocol: TCP, port: 6443}
    - to:
        - ipBlock:
            cidr: 10.43.0.1/32
      ports:
        - {protocol: TCP, port: 443}
YAML
  kubectl -n "$namespace" wait cluster/"$name" --for=condition=Ready --timeout="$database_timeout"
}

# Chart values for RELEASE against the CNPG cluster DATABASE. The trace build refuses staging and
# production, so the release runs as local.
values() {
  local release=$1 database=$2
  cat <<YAML
fullnameOverride: $release
product: $product
deploymentEnvironment: local
podLabels:
  baukit.dev/e2e-database: $database
backing:
  postgres:
    mode: dedicated
    dedicated:
      clusterName: $database
config:
  otlpEndpoint: $collector_endpoint
  overrides:
    # The workload calls the API directly, without an ingress hop.
    RATE_LIMIT__TRUSTED_PROXY_HOPS: 0
    WORKER__POLL_INTERVAL_MILLISECONDS: 250
    # JobLease.tla knows the workers w1 and w2.
    WORKER__WORKER_ID: w1
networkPolicy:
  dns:
    k3sCompatible: true
  additionalEgress:
    - to:
        - namespaceSelector:
            matchLabels:
              kubernetes.io/metadata.name: observability
          podSelector:
            matchLabels:
              app.kubernetes.io/name: otel-collector
      ports:
        - {protocol: TCP, port: 4317}
api:
  image:
    repository: $image_repository
    tag: $image_tag
    pullPolicy: Never
  env:
    - {name: BAUKIT_TRACE_DIR, value: /traces}
  volumes:
    - name: traces
      persistentVolumeClaim:
        claimName: $release-traces
  volumeMounts:
    - {name: traces, mountPath: /traces}
  networkPolicy:
    additionalIngress:
      - from:
          - podSelector:
              matchLabels:
                app.kubernetes.io/name: $release-workload
        ports:
          - {protocol: TCP, port: 8080}
worker:
  enabled: true
  image:
    repository: $image_repository-worker
    tag: $image_tag
    pullPolicy: Never
  command: [/app/worker]
  env:
    - {name: BAUKIT_TRACE_DIR, value: /traces}
  volumes:
    - name: traces
      persistentVolumeClaim:
        claimName: $release-traces
  volumeMounts:
    - {name: traces, mountPath: /traces}
migration:
  enabled: true
  image:
    repository: $image_repository-migrate
    tag: $image_tag
    pullPolicy: Never
  command: [/app/migrate]
YAML
}

# The trace PVC the product writes to, and the workload's NetworkPolicy.
workload_volume() {
  local release=$1
  cat <<YAML
apiVersion: v1
kind: PersistentVolumeClaim
metadata:
  name: $release-traces
  labels:
    app.kubernetes.io/part-of: e2e
spec:
  accessModes: [ReadWriteOnce]
  resources:
    requests:
      storage: 256Mi
---
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata:
  name: $release-workload
spec:
  podSelector:
    matchLabels:
      app.kubernetes.io/name: $release-workload
  policyTypes: [Ingress, Egress]
  egress:
    - to:
        - podSelector:
            matchLabels:
              app.kubernetes.io/instance: $release
              app.kubernetes.io/component: api
      ports:
        - {protocol: TCP, port: 8080}
YAML
}

# The workload Job mounts the trace PVC read-only, so collect can copy the files out of it after the
# product stopped.
workload() {
  local release=$1 device
  device=$(python3 -c 'import uuid; print(uuid.uuid4())')
  cat <<YAML
apiVersion: batch/v1
kind: Job
metadata:
  name: $release-workload
  labels:
    app.kubernetes.io/name: $release-workload
    app.kubernetes.io/part-of: e2e
    baukit.dev/process: probe
spec:
  backoffLimit: 0
  activeDeadlineSeconds: 1800
  ttlSecondsAfterFinished: 600
  template:
    metadata:
      labels:
        app.kubernetes.io/name: $release-workload
    spec:
      restartPolicy: Never
      priorityClassName: tenant-standard
      automountServiceAccountToken: false
      enableServiceLinks: false
      terminationGracePeriodSeconds: 0
      securityContext:
        runAsNonRoot: true
        runAsUser: 65532
        runAsGroup: 65532
        seccompProfile: {type: RuntimeDefault}
      containers:
        - name: workload
          image: $workload_image
          command: [sh, -c]
          args:
            - python3 /workload/trace_workload.py --api-url http://$release --stop-file /tmp/stop --device-id $device && exec sleep 3600
          resources:
            requests: {cpu: 10m, memory: 96Mi, ephemeral-storage: 16Mi}
            limits: {memory: 96Mi, ephemeral-storage: 64Mi}
          securityContext:
            allowPrivilegeEscalation: false
            readOnlyRootFilesystem: true
            capabilities: {drop: [ALL]}
          volumeMounts:
            - {name: workload, mountPath: /workload, readOnly: true}
            - {name: traces, mountPath: /traces, readOnly: true}
            - {name: tmp, mountPath: /tmp}
      volumes:
        - name: workload
          configMap:
            name: $release-workload
        - name: traces
          persistentVolumeClaim:
            claimName: $release-traces
        - name: tmp
          emptyDir:
            sizeLimit: 16Mi
YAML
}

install() {
  local namespace=$1 release=$2 database=$3
  rm -f "$mark_dir/$release.evicted"
  kubectl -n "$namespace" create configmap "$release-workload" --from-file="$e2e_dir/trace_workload.py" \
    --dry-run=client -o yaml | kubectl -n "$namespace" apply -f - >/dev/null
  workload_volume "$release" | kubectl -n "$namespace" apply -f - >/dev/null
  values "$release" "$database" | helm upgrade --install "$release" "$chart" --namespace "$namespace" \
    --values - --wait --timeout "$install_timeout"
  workload "$release" | kubectl -n "$namespace" apply -f - >/dev/null
}

workload_log() { kubectl -n "$1" logs job/"$2-workload" 2>/dev/null || true; }
finished_rounds() { workload_log "$1" "$2" | grep -c '^ok ' || true; }

traffic() {
  local namespace=$1 release=$2 rounds=$3 target deadline
  target=$(($(finished_rounds "$namespace" "$release") + rounds))
  deadline=$((SECONDS + traffic_timeout_seconds))
  until (($(finished_rounds "$namespace" "$release") >= target)); do
    if ((SECONDS >= deadline)); then
      printf 'the trace workload did not finish %s more rounds within %ss\n' "$rounds" "$traffic_timeout_seconds" >&2
      workload_log "$namespace" "$release" | tail -n 20 >&2
      return 1
    fi
    sleep 2
  done
  printf 'trace workload: %s rounds finished\n' "$(finished_rounds "$namespace" "$release")"
}

# Evicts through the Eviction API, which honours PodDisruptionBudgets like kubectl drain, and waits
# until every evicted pod is gone and the Deployments are available again.
evict() {
  local namespace=$1 release=$2 pod pods=()
  mapfile -t pods < <(kubectl -n "$namespace" get pods -o name \
    -l "app.kubernetes.io/instance=$release,app.kubernetes.io/component in (api,worker)")
  ((${#pods[@]})) || { printf 'no pods of %s to evict\n' "$release" >&2; return 1; }
  mkdir -p "$mark_dir"
  [[ -e $mark_dir/$release.evicted ]] || printf '%s\n' "${pods[@]#pod/}" >"$mark_dir/$release.evicted"
  for pod in "${pods[@]}"; do
    kubectl create --raw "/api/v1/namespaces/$namespace/pods/${pod#pod/}/eviction" -f - >/dev/null <<JSON
{"apiVersion": "policy/v1", "kind": "Eviction", "metadata": {"name": "${pod#pod/}", "namespace": "$namespace"}}
JSON
    printf 'evicted %s\n' "$pod"
  done
  kubectl -n "$namespace" wait --for=delete "${pods[@]}" --timeout="$evict_timeout" >/dev/null
  kubectl -n "$namespace" rollout status deployment "$release-api" --timeout="$evict_timeout"
  kubectl -n "$namespace" rollout status deployment "$release-worker" --timeout="$evict_timeout"
}

# Usage: last_round < LOG. The highest round number in a workload log, 0 before the first round.
last_round() { awk '$1 == "ok" || $1 == "fail" { sub(":", "", $2); if ($2 + 0 > n) n = $2 + 0 } END { print n + 0 }'; }

# Usage: failed_after ROUND < LOG. Counts the failed rounds numbered above ROUND.
failed_after() { awk -v after="$1" '$1 == "fail" { sub(":", "", $2); if ($2 + 0 > after) n++ } END { print n + 0 }'; }

mark() {
  mkdir -p "$mark_dir"
  workload_log "$1" "$2" | last_round >"$mark_dir/$2.mark"
  printf 'trace workload: disruption starts after round %s\n' "$(cat "$mark_dir/$2.mark")"
}

outage_seen() {
  local after failed
  after=$(cat "$mark_dir/$2.mark" 2>/dev/null) || { printf 'no mark for %s; run mark first\n' "$2" >&2; return 1; }
  failed=$(workload_log "$1" "$2" | failed_after "$after")
  if [[ $failed == 0 ]]; then
    printf 'no trace workload round after round %s failed, so the traffic never met the disruption\n' "$after" >&2
    return 1
  fi
  printf 'trace workload: %s rounds failed during the disruption\n' "$failed"
}

workload_pod() {
  kubectl -n "$1" get pods -l "app.kubernetes.io/name=$2-workload" -o jsonpath='{.items[0].metadata.name}'
}

primary() { kubectl -n "$1" get cluster "$2" -o jsonpath='{.status.currentPrimary}'; }

# Stops the workload, then scales the product to zero so every process closed its trace file.
stop_traffic() {
  local namespace=$1 release=$2 pod deadline
  pod=$(workload_pod "$namespace" "$release")
  kubectl -n "$namespace" exec "$pod" -- touch /tmp/stop
  deadline=$((SECONDS + stop_timeout_seconds))
  until workload_log "$namespace" "$release" | grep -qx stopped; do
    ((SECONDS < deadline)) || { printf 'the trace workload did not stop\n' >&2; return 1; }
    sleep 1
  done
  kubectl -n "$namespace" scale deployment "$release-api" "$release-worker" --replicas=0 >/dev/null
  deadline=$((SECONDS + stop_timeout_seconds * 3))
  until [[ -z $(kubectl -n "$namespace" get pods -o name -l "app.kubernetes.io/instance=$release,app.kubernetes.io/component in (api,worker)") ]]; do
    ((SECONDS < deadline)) || { printf 'the product pods did not stop\n' >&2; return 1; }
    sleep 2
  done
}

copy_traces() {
  local namespace=$1 release=$2 database=$3 traces=$4 pod
  mkdir -p "$traces"
  pod=$(workload_pod "$namespace" "$release")
  kubectl -n "$namespace" exec "$pod" -- tar -C /traces -cf - . | tar -C "$traces" -xf -
  kubectl -n "$namespace" exec "$(primary "$namespace" "$database")" -c postgres -- \
    psql -U postgres -d app -XtAq -v ON_ERROR_STOP=1 -c 'SELECT line FROM baukit_trace_events ORDER BY seq' \
    >"$traces/database.ndjson"
}

# Usage: check_collect LOG. Fails on a rejected trace or a required model without an accepted trace.
check_collect() {
  local log=$1 status=0 model
  grep -E '^(FAIL|line|event)' "$log" | head -n 4 >&2 || true
  for model in $required_models; do
    if grep -q "^ok .*/$model/" "$log"; then
      printf 'accepted %s %s\n' "$model" "$(grep -c "^ok .*/$model/" "$log")"
    else
      printf 'collect accepted no %s trace\n' "$model" >&2
      status=1
    fi
  done
  return "$status"
}

# Usage: check_traces RELEASE OUT. Validates the files in OUT/traces.
check_traces() {
  local release=$1 out=$2 status=0
  local baukit=${BAUKIT_E2E_BAUKIT_BIN:-$repo_root/cli/target/trace-e2e/debug/baukit}
  python3 "$e2e_dir/trace_mid_history.py" "$out/traces" "$mark_dir/$release.evicted" "$out/left-out" || return 1
  (cd "$repo_root" && "$baukit" models trace --collect "$out/traces" --models models) >"$out/collect.log" 2>&1 ||
    status=$?
  check_collect "$out/collect.log" || status=1
  [[ $status == 0 ]] || { printf 'trace validation failed; see %s/collect.log\n' "$out" >&2; return 1; }
}

collect() {
  local namespace=$1 release=$2 database=$3 out=$4
  mkdir -p "$out"
  stop_traffic "$namespace" "$release"
  copy_traces "$namespace" "$release" "$database" "$out/traces"
  check_traces "$release" "$out"
}

# Usage: forward NAMESPACE TARGET PORT LOG. Starts a port-forward and prints its PID and local port.
forward() {
  local namespace=$1 target=$2 port=$3 log=$4 pid local_port deadline
  kubectl -n "$namespace" port-forward "$target" ":$port" >"$log" 2>&1 &
  pid=$!
  deadline=$((SECONDS + 30))
  until local_port=$(sed -n 's/^Forwarding from 127\.0\.0\.1:\([0-9]*\) .*/\1/p' "$log" | head -n 1) && [[ -n $local_port ]]; do
    if ! kill -0 "$pid" 2>/dev/null || ((SECONDS >= deadline)); then
      kill "$pid" 2>/dev/null || true
      cat "$log" >&2
      return 1
    fi
    sleep 1
  done
  printf '%s %s\n' "$pid" "$local_port"
}

otlp() {
  local namespace=$1 release=$2 dir api tempo status=0
  kubectl -n "$namespace" scale deployment "$release-api" --replicas=1 >/dev/null
  kubectl -n "$namespace" rollout status deployment "$release-api" --timeout="$evict_timeout"
  dir=$(mktemp -d)
  api=$(forward "$namespace" "deployment/$release-api" 8080 "$dir/api.log") || { rm -rf "$dir"; return 1; }
  tempo=$(forward observability svc/tempo 3200 "$dir/tempo.log") || { kill "${api% *}"; rm -rf "$dir"; return 1; }
  python3 "$e2e_dir/otlp_trace.py" --api-url "http://127.0.0.1:${api#* }" --tempo-url "http://127.0.0.1:${tempo#* }" \
    --timeout "$otlp_timeout_seconds" || status=$?
  kill "${api% *}" "${tempo% *}" 2>/dev/null || true
  rm -rf "$dir"
  return "$status"
}

uninstall() {
  local namespace=$1 release=$2 database=$3
  kubectl -n "$namespace" delete job "$release-workload" --ignore-not-found --wait=false --cascade=foreground
  helm uninstall "$release" --namespace "$namespace" --ignore-not-found --wait --timeout 3m || true
  kubectl -n "$namespace" delete networkpolicy,configmap "$release-workload" --ignore-not-found
  kubectl -n "$namespace" delete pvc "$release-traces" --ignore-not-found --wait=false
  kubectl -n "$namespace" delete cluster "$database" --ignore-not-found --wait=true --timeout=4m
  kubectl -n "$namespace" delete networkpolicy "$database" --ignore-not-found
}

main() {
  local command=${1:-}
  (($#)) && shift
  case "$command:$#" in
    build:1) build "$@" ;;
    import:1) import_images "$@" ;;
    database:2 | database:3) database "$@" ;;
    values:2) values "$@" ;;
    install:3) install "$@" ;;
    traffic:3) traffic "$@" ;;
    evict:2) evict "$@" ;;
    mark:2) mark "$@" ;;
    outage-seen:2) outage_seen "$@" ;;
    last-round:0) last_round ;;
    failed-after:1) failed_after "$@" ;;
    collect:4) collect "$@" ;;
    otlp:2) otlp "$@" ;;
    uninstall:3) uninstall "$@" ;;
    check-traces:2) check_traces "$@" ;;
    check-collect:1) check_collect "$@" ;;
    workload:1) workload "$@" ;;
    workload-volume:1) workload_volume "$@" ;;
    *) usage ;;
  esac
}

if [[ ${BASH_SOURCE[0]} == "$0" ]]; then
  main "$@"
fi
