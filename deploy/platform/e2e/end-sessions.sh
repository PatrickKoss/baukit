#!/usr/bin/env bash
# Usage: end-sessions.sh DATABASE...
# Ends every session on the databases of the shared postgres-cluster and waits until each is gone. PgBouncer keeps the
# server connections of clients that left for 10 minutes, and PostgreSQL refuses DROP DATABASE until then. Run it when
# no client is left. The superuser runs in a namespace of its own, since Falco reports an exec into postgres.
# A run that a signal ends leaves its objects behind, and the next one removes them first.
set -euo pipefail

[[ $# -gt 0 ]] || { printf 'usage: %s DATABASE...\n' "${0##*/}" >&2; exit 2; }
for database in "$@"; do
  [[ $database =~ ^[a-z][a-z0-9_]*$ ]] || { printf 'not a database name: %s\n' "$database" >&2; exit 2; }
done
role=e2e_end_${1#e2e_}
name=${role//_/-}
databases=$(printf ",'%s'" "$@")
job_seconds=120
connect_seconds=90

remove() {
  kubectl delete namespace "$name" --ignore-not-found --wait=true --timeout=3m &&
    kubectl -n postgres delete databaserole "$name" --ignore-not-found --wait=true --timeout=1m &&
    kubectl -n postgres delete secret "$name" --ignore-not-found
}

login_secret() {
  kubectl create secret generic "$name" --type=kubernetes.io/basic-auth --from-literal=username="$role" \
    --from-literal=password="$password" --dry-run=client -o yaml
}

end_sessions() (
  set -e
  image=$(kubectl -n postgres get cluster postgres-cluster -o jsonpath='{.status.image}')
password=$(openssl rand -hex 18)
login_secret | kubectl -n postgres apply -f -
kubectl apply -f - <<YAML
apiVersion: postgresql.cnpg.io/v1
kind: DatabaseRole
metadata:
  name: $name
  namespace: postgres
spec:
  cluster: {name: postgres-cluster}
  name: $role
  login: true
  superuser: true
  connectionLimit: 2
  databaseRoleReclaimPolicy: delete
  passwordSecret: {name: $name}
---
apiVersion: v1
kind: Namespace
metadata:
  name: $name
  labels:
    baukit.dev/tenant: "true"
    baukit.dev/postgres-client: "true"
    pod-security.kubernetes.io/enforce: restricted
    pod-security.kubernetes.io/enforce-version: v1.37
    pod-security.kubernetes.io/audit: restricted
    pod-security.kubernetes.io/warn: restricted
YAML
kubectl -n postgres wait "databaserole/$name" --for=jsonpath='{.status.applied}'=true --timeout=2m
login_secret | kubectl -n "$name" apply -f -
kubectl -n "$name" apply -f - <<YAML
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata:
  name: allow-shared-postgres
spec:
  podSelector: {}
  policyTypes: [Egress]
  egress:
    - to:
        - namespaceSelector:
            matchLabels:
              kubernetes.io/metadata.name: postgres
      ports:
        - {protocol: TCP, port: 5432}
---
apiVersion: batch/v1
kind: Job
metadata:
  name: end-sessions
  labels:
    app.kubernetes.io/name: end-sessions
    app.kubernetes.io/part-of: e2e
    baukit.dev/process: superuser
spec:
  backoffLimit: 0
  activeDeadlineSeconds: $job_seconds
  ttlSecondsAfterFinished: 600
  template:
    metadata:
      labels:
        app.kubernetes.io/name: end-sessions
        baukit.dev/postgres-client: "true"
    spec:
      restartPolicy: Never
      priorityClassName: tenant-standard
      terminationGracePeriodSeconds: 0
      automountServiceAccountToken: false
      enableServiceLinks: false
      securityContext:
        runAsNonRoot: true
        runAsUser: 26
        runAsGroup: 26
        seccompProfile: {type: RuntimeDefault}
      containers:
        - name: psql
          image: $image
          command: [bash, -euc]
          args:
            # k3s refuses a new pod's connections until its network policy controller has seen the pod.
            - |
              until refused=\$(psql -XtAq -c 'SELECT 1' 2>&1); do
                ((SECONDS < $connect_seconds)) || { printf '%s\n' "\$refused" >&2; exit 1; }
                sleep 1
              done
              exec psql -X -v ON_ERROR_STOP=1 -c "SELECT datname, usename, application_name,
                pg_terminate_backend(pid, 10000) AS ended FROM pg_stat_activity WHERE datname IN (${databases#,})"
          env:
            - {name: PGHOST, value: postgres-cluster-rw.postgres}
            - {name: PGDATABASE, value: postgres}
            - {name: PGSSLMODE, value: require}
            - {name: PGCONNECT_TIMEOUT, value: "15"}
            - name: PGUSER
              valueFrom: {secretKeyRef: {name: $name, key: username}}
            - name: PGPASSWORD
              valueFrom: {secretKeyRef: {name: $name, key: password}}
          resources:
            requests: {cpu: 10m, memory: 64Mi, ephemeral-storage: 16Mi}
            limits: {memory: 64Mi, ephemeral-storage: 64Mi}
          securityContext:
            allowPrivilegeEscalation: false
            readOnlyRootFilesystem: true
            capabilities: {drop: [ALL]}
YAML

deadline=$((SECONDS + job_seconds + 30))
until ended=$(kubectl -n "$name" get job end-sessions -o jsonpath='{.status.conditions[?(@.status=="True")].type}') &&
  [[ " $ended " == *' Complete '* || " $ended " == *' Failed '* ]]; do
  ((SECONDS < deadline)) || { printf 'the Job that ends the sessions did not finish\n' >&2; break; }
  sleep 2
done
kubectl -n "$name" logs job/end-sessions || true
[[ " $ended " == *' Complete '* ]] || { kubectl -n "$name" describe job,pod >&2; exit 1; }
)

remove
set +e
end_sessions
status=$?
remove || status=1
exit "$status"
