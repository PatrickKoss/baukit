#!/usr/bin/env bash
set -euo pipefail

e2e_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
platform_dir=$(cd -- "$e2e_dir/.." && pwd)
repo_root=$(cd -- "$platform_dir/../.." && pwd)

# shellcheck source=deploy/platform/local-git-http.sh
source "$platform_dir/local-git-http.sh"
# shellcheck source=deploy/platform/flux-lockdown.sh
source "$platform_dir/flux-lockdown.sh"
# shellcheck source=deploy/platform/runtime-identity.sh
source "$platform_dir/runtime-identity.sh"
# shellcheck source=deploy/platform/registry-mirrors.sh
source "$platform_dir/registry-mirrors.sh"
# shellcheck source=scripts/own-session.sh
source "$repo_root/scripts/own-session.sh"
# shellcheck source=deploy/lib/tools.sh
. "$repo_root/deploy/lib/tools.sh"
# shellcheck source=deploy/platform/e2e/k3s-checks.sh
source "$e2e_dir/k3s-checks.sh"

snapshot_port=9418
echo_image=localhost/baukit-e2e/echo:local
echo_faulty_image=localhost/baukit-e2e/echo-faulty:local
echo_fading_image=localhost/baukit-e2e/echo-fading:local
# A second tag of the echo image, so tests/api-disruption can roll out an image tag change.
echo_next_image=localhost/baukit-e2e/echo:next
# Stand-in for a product web image, for the chart's web component in tests/ingress.
web_image=localhost/baukit-e2e/web:local
ready_timeout=30m
stats_interval_seconds=15
e2e_subnet_first=100
e2e_subnet_last=199
subnet_attempts=5
tried_subnets=()

three_nodes=false
node_count=1
cluster_name=
keep_cluster=false
overlay_dir=$e2e_dir/overlay
test_dirs=("$e2e_dir/tests")
suites_given=false
shard_spec=
shard_index=
shard_total=
without=()
heavy_slot_dir=${BAUKIT_HEAVY_SLOT_DIR:-}
ready_poll_seconds=5
dependency_requeue=1s
node_registration_attempts=60
# A hosted CI runner's 16 GB, so a platform that outgrows it also fails on larger hosts. k3d reports
# the limit to kubelet about 2% high.
server_memory=15600m
# With three nodes the platform runs on the two agents. The three limits add up to the one above.
three_node_server_memory=2800m
three_node_agent_memory=6400m
three_node_agents=2
# No suite of the three-node run needs these, and their requests would not fit on two agents.
three_node_without=(falco keycloak kured redis redis-ca)
# Every workload without a toleration runs on an agent, so the API server calls each webhook across nodes.
three_node_server_taint='--node-taint=node-role.kubernetes.io/control-plane:NoSchedule@server:0'
three_node_suites=(
  "$e2e_dir/tests/netpol"
  "$e2e_dir/tests/admission"
  "$e2e_dir/tests/traefik-edge"
  "$e2e_dir/node-tests/webhook-placement"
  "$e2e_dir/node-tests/postgres-replica-failover"
)
# The suites import the echo image long before a pod uses it. On a host disk above kubelet's 85%
# default, image GC would delete it and the tenant pod fails with ErrImageNeverPull.
kubelet_image_gc_arg='--kubelet-arg=image-gc-high-threshold=100@server:0'
kubelet_sync_frequency_arg='--kubelet-arg=sync-frequency=5s@server:0'
etcd_no_fsync_arg='--etcd-arg=unsafe-no-fsync=true@server:0'
node_registration_poll_seconds=${BAUKIT_E2E_NODE_POLL_SECONDS:-2}
failed_poll_limit=18
gate_locks=$repo_root/templates/common/__strict__/scripts/gate_locks.py
# Usage: set_run_paths RUN_NAME
set_run_paths() {
  cluster_lock=${BAUKIT_E2E_CLUSTER_LOCK:-${XDG_CACHE_HOME:-$HOME/.cache}/baukit/$1.lock}
  artifacts_dir=${BAUKIT_E2E_ARTIFACTS:-$repo_root/.ci-gate/$1}
  case $artifacts_dir in
    /*) ;;
    *) artifacts_dir=$PWD/$artifacts_dir ;;
  esac
}
set_run_paths platform-e2e
state_parent=${BAUKIT_E2E_STATE_DIR:-${XDG_STATE_HOME:-$HOME/.local/state}/baukit-platform-e2e}
flux_version=
# Suites that run the trace-enabled generated backend (trace-fixture.sh).
trace_suites=(postgres-failover node-drain secret-reload)
tla2tools_jar=${TLA2TOOLS_JAR:-${BAUKIT_TOOLS_DIR:-$repo_root/.tools}/bin/tla2tools}

usage() {
  cat >&2 <<EOF
usage: ${0##*/} [--three-nodes] [--keep] [--suite DIR] [--shard K/N] [--cluster-name NAME] [--without NAME]...

Creates a disposable k3d cluster with the composed platform, runs the chainsaw
suites under deploy/platform/e2e/tests and deletes the cluster again.

  --three-nodes        one server and two agents instead of one server, and only the
                       suites in which a connection between nodes matters
  --keep               keep the cluster and snapshot server after the run
  --suite DIR          run this test directory, for example tests/smoke; repeatable
  --shard K/N          run deterministic longest-first shard K of N (1 <= K <= N)
  --cluster-name NAME  k3d cluster name (default: baukit-platform-e2e, or
                       baukit-platform-e2e-nodes with --three-nodes)
  --without NAME       leave out the Flux Kustomization e2e-NAME and drop it from
                       every dependsOn list; repeatable
EOF
  exit 2
}

parse_args() {
  while (($#)); do
    case $1 in
      --three-nodes) three_nodes=true ;;
      --keep) keep_cluster=true ;;
      --suite)
        (($# >= 2)) || usage
        [[ $suites_given == true ]] || test_dirs=()
        suites_given=true
        test_dirs+=("$(suite_path "$2")")
        shift
        ;;
      --shard)
        (($# >= 2)) || usage
        shard_spec=$2
        shift
        ;;
      --shard=*)
        shard_spec=${1#--shard=}
        ;;
      --cluster-name)
        (($# >= 2)) || usage
        cluster_name=$2
        shift
        ;;
      --without)
        (($# >= 2)) || usage
        without+=("e2e-$2")
        shift
        ;;
      *) usage ;;
    esac
    shift
  done
  if [[ -n $shard_spec ]]; then
    if [[ $suites_given == true || $three_nodes == true ]]; then
      printf 'ERROR: --shard cannot be combined with --suite or --three-nodes\n' >&2
      exit 2
    fi
    local shard_out shard_without comp
    shard_out=$(python3 "$e2e_dir/shard.py" --tests-dir "$e2e_dir/tests" --shard "$shard_spec") || exit 2
    shard_index=${shard_spec%/*}
    shard_total=${shard_spec#*/}
    mapfile -t test_dirs <<<"$shard_out"
    shard_without=$(python3 "$e2e_dir/shard.py" --tests-dir "$e2e_dir/tests" --shard "$shard_spec" --without-args) || exit 2
    if [[ -n $shard_without ]]; then
      while IFS= read -r comp; do
        [[ -n $comp ]] || continue
        leaves_out "$comp" || without+=("e2e-$comp")
      done <<<"$shard_without"
    fi
  fi
  apply_topology
  if [[ ! $cluster_name =~ ^[a-z0-9][a-z0-9-]*$ ]]; then
    printf 'ERROR: --cluster-name must contain only lowercase letters, digits or hyphens\n' >&2
    exit 2
  fi
}

# Sets what differs between the two clusters. Each has its own name, lock and artifacts, so one run
# never waits for, deletes or overwrites the other.
apply_topology() {
  local run=platform-e2e name
  if [[ $three_nodes == true ]]; then
    run=platform-e2e-nodes
    node_count=$((three_node_agents + 1))
    server_memory=$three_node_server_memory
    overlay_dir=$e2e_dir/overlay-three-nodes
    [[ $suites_given == true ]] || test_dirs=("${three_node_suites[@]}")
    for name in "${three_node_without[@]}"; do
      without+=("e2e-$name")
    done
  elif [[ -n $shard_spec ]]; then
    run="platform-e2e-s${shard_index}of${shard_total}"
  fi
  cluster_name=${cluster_name:-baukit-$run}
  set_run_paths "$run"
}

# Usage: leaves_out NAME. True when the run has no Flux Kustomization e2e-NAME.
leaves_out() {
  local name
  for name in "${without[@]}"; do
    [[ $name == "e2e-$1" ]] && return 0
  done
  return 1
}

# Extra k3d arguments of the three-node cluster, one per line.
three_node_args() {
  printf '%s\n' \
    --agents "$three_node_agents" \
    --agents-memory "$three_node_agent_memory" \
    --k3s-arg "$three_node_server_taint" \
    --k3s-arg '--protect-kernel-defaults@agent:*' \
    --k3s-arg "${kubelet_image_gc_arg%@*}@agent:*" \
    --k3s-arg "${kubelet_sync_frequency_arg%@*}@agent:*"
  platform_local_kubelet_args 'agent:*'
}

suite_path() {
  local candidate
  for candidate in "$1" "$e2e_dir/$1" "$e2e_dir/tests/$1" "$e2e_dir/node-tests/$1"; do
    if [[ -f $candidate/chainsaw-test.yaml ]]; then
      (cd -- "$candidate" && pwd)
      return
    fi
  done
  printf 'ERROR: no chainsaw-test.yaml in suite %s\n' "$1" >&2
  exit 2
}

require_tools() {
  baukit_use_tools "$repo_root" chainsaw flux helm k3d kubectl kustomize
  flux_version=v$(baukit_tool_version "$repo_root" flux)
  local missing=() tool need_cargo=false
  for tool in docker flock git openssl python3 tar; do
    command -v "$tool" >/dev/null 2>&1 || missing+=("$tool")
  done
  if [[ -z ${BAUKIT_CLI:-} || ! -x ${BAUKIT_CLI:-} ]]; then
    if needs_trace_fixture || selects_suite observe-access; then
      need_cargo=true
    fi
  fi
  if needs_trace_fixture; then
    for tool in java rsync; do
      command -v "$tool" >/dev/null 2>&1 || missing+=("$tool")
    done
    [[ -f $tla2tools_jar ]] || missing+=("tla2tools (scripts/install-deploy-tools.sh --only tla2tools)")
  fi
  if [[ $need_cargo == true ]]; then
    command -v cargo >/dev/null 2>&1 || missing+=(cargo)
  fi
  if ((${#missing[@]})); then
    printf 'ERROR: missing required tools: %s\n' "${missing[*]}" >&2
    exit 2
  fi
}

# Usage: selects_suite SUITE... True when the run includes one of the suites.
selects_suite() {
  local test_dir suite
  for test_dir in "${test_dirs[@]}"; do
    [[ $test_dir == "$e2e_dir/tests" ]] && return 0
    for suite in "$@"; do
      [[ ${test_dir%/} == */tests/$suite ]] && return 0
    done
  done
  return 1
}

# True when a selected suite deploys the trace fixture.
needs_trace_fixture() {
  selects_suite "${trace_suites[@]}"
}

# tests/observe-access runs `baukit observe` from this checkout against the cluster.
build_observe_cli() {
  selects_suite observe-access || return 0
  export BAUKIT_E2E_REPO_ROOT=$repo_root
  if [[ -n ${BAUKIT_CLI:-} && -x $BAUKIT_CLI ]]; then
    printf 'Reusing prebuilt baukit CLI at %s\n' "$BAUKIT_CLI"
    export BAUKIT_CLI
    return 0
  fi
  printf 'Building the baukit CLI for tests/observe-access\n'
  cargo build --quiet --manifest-path "$repo_root/cli/Cargo.toml" --bin baukit
  export BAUKIT_CLI=${CARGO_TARGET_DIR:-$repo_root/cli/target}/debug/baukit
}

take_cluster_lock() {
  mkdir -p -- "$(dirname -- "$cluster_lock")"
  local fd
  exec {fd}>"$cluster_lock"
  printf 'Waiting for %s\n' "$cluster_lock"
  flock "$fd"
}

# Re-runs the command under a docker-heavy lease from gate_locks.py, unless the caller (the
# gate's platform-e2e step) already holds a docker-heavy slot.
hold_heavy_slot() {
  [[ -n $heavy_slot_dir ]] || return 0
  PYTHONPATH="$repo_root/scripts" python3 "$gate_locks" holds docker-heavy && return 0
  PYTHONPATH="$repo_root/scripts" exec python3 "$gate_locks" lease docker-heavy -- "$@"
}

state_dir=
kubeconfig=
snapshot_container=
local_registry_name=
local_registry_port=
local_registry_created=false
shared_pg_pid=
failover_pg_pid=
trace_build_pid=
snapshot_build_pid=
echo_build_pid=
cluster_created=false
artifacts_collected=false
started=

# k3d keeps the network when a container outside the cluster is still attached, such as the client of
# an interrupted suite.
remove_cluster_network() {
  local network=k3d-$cluster_name containers container
  containers=$(docker network inspect "$network" --format '{{range $id, $_ := .Containers}}{{$id}} {{end}}' 2>/dev/null) || return 0
  for container in $containers; do
    in_own_session docker network disconnect --force "$network" "$container" >/dev/null || true
  done
  in_own_session docker network rm "$network" >/dev/null
}

cleanup() {
  trap '' HUP INT TERM
  local status=$1 running
  mapfile -t running < <(jobs -p)
  ((${#running[@]} == 0)) || {
    kill "${running[@]}" 2>/dev/null || true
    wait "${running[@]}" 2>/dev/null || true
  }
  if [[ $cluster_created == true && $artifacts_collected == false ]] && { ((status != 0)) || [[ ${BAUKIT_E2E_ALWAYS_COLLECT:-0} == 1 ]]; }; then
    artifacts_collected=true
    collect_artifacts || printf 'WARNING: artifact collection failed\n' >&2
  fi
  if [[ $keep_cluster == true ]]; then
    printf 'Kept cluster %s. KUBECONFIG=%s\n' "$cluster_name" "$kubeconfig"
  else
    if [[ $local_registry_created == true && -n $local_registry_name ]]; then
      in_own_session k3d registry delete "$local_registry_name" >/dev/null 2>&1 || true
    fi
    if [[ $cluster_created == true ]]; then
      in_own_session bash "$platform_dir/registry-mirrors.sh" detach "k3d-$cluster_name" || true
      in_own_session k3d cluster delete "$cluster_name" >/dev/null || ((status)) || status=1
      remove_cluster_network || ((status)) || status=1
    fi
    [[ -n $snapshot_container ]] && in_own_session docker rm -f -v "$snapshot_container" >/dev/null 2>&1 || true
    [[ -n $state_dir ]] && rm -rf -- "$state_dir"
  fi
  printf 'Artifacts: %s\n' "$artifacts_dir"
  if [[ -n $started ]]; then
    printf 'platform-e2e cluster time %ss, exit %s\n' "$((SECONDS - started))" "$status"
  fi
  trap - EXIT
  exit "$status"
}

cluster_exists() {
  k3d cluster list --no-headers 2>/dev/null | awk '{print $1}' | grep -Fqx -- "$cluster_name"
}

# The cluster network must sit inside nodeCIDR (10.89.0.0/16) from overlays/local/cluster-network, so
# the node-cidr NetworkPolicies match the node. Picks the first /24 that overlaps no IPv4 subnet of a
# Docker network, whose gateway .1 no running container publishes a port on (a leaked container can
# outlive its network), and is not in $tried_subnets.
free_subnet() {
  if [[ -n ${BAUKIT_E2E_SUBNET:-} ]]; then
    printf '%s\n' "$BAUKIT_E2E_SUBNET"
    return
  fi
  local used bound
  used=$(docker network ls -q | xargs -r docker network inspect --format '{{range .IPAM.Config}}{{.Subnet}} {{end}}')
  bound=$(docker ps --format '{{.Ports}}' | grep -oE '10\.89\.[0-9]+\.1:' | sed 's#:$#/32#' || true)
  python3 -c '
import ipaddress, sys
first, last, used = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3].split()
taken = [ipaddress.ip_network(s, strict=False) for s in used + sys.argv[4:]]
taken = [n for n in taken if n.version == 4]
for third in range(first, last + 1):
    candidate = ipaddress.ip_network(f"10.89.{third}.0/24")
    if not any(candidate.overlaps(n) for n in taken):
        print(candidate)
        sys.exit(0)
sys.exit(1)
' "$e2e_subnet_first" "$e2e_subnet_last" "$used $bound" "${tried_subnets[@]}" && return
  printf 'ERROR: no free /24 in 10.89.%s-%s.0; set BAUKIT_E2E_SUBNET\n' "$e2e_subnet_first" "$e2e_subnet_last" >&2
  exit 1
}

# Docker can still refuse the subnet when a network appears between free_subnet and the create, so a
# "Pool overlaps" failure retries with the next free /24. An explicit BAUKIT_E2E_SUBNET never retries.
create_k3d_cluster() {
  local attempt subnet errors=$state_dir/k3d-create.err
  for ((attempt = 1; ; attempt++)); do
    subnet=$(free_subnet)
    if k3d_create_local_cluster "$cluster_name" "$@" --subnet "$subnet" \
      --kubeconfig-update-default=false \
      --kubeconfig-switch-context=false >/dev/null 2>"$errors"; then
      return
    fi
    cat -- "$errors" >&2
    if [[ -n ${BAUKIT_E2E_SUBNET:-} ]] || ! grep -Fq 'Pool overlaps' "$errors" || ((attempt >= subnet_attempts)); then
      return 1
    fi
    printf 'Subnet %s overlaps another Docker network; retrying with the next one\n' "$subnet" >&2
    tried_subnets+=("$subnet")
    k3d cluster delete "$cluster_name" >/dev/null 2>&1 || true
  done
}

free_ports() {
  python3 "$platform_dir/free_ports.py" "$1"
}

create_local_registry() {
  local_registry_name="${cluster_name}-reg"
  local_registry_port=$(free_ports 1)
  k3d registry delete "$local_registry_name" >/dev/null 2>&1 || true
  platform_pull_missing_images "$registry_mirror_image"
  local_registry_created=true
  k3d registry create "$local_registry_name" \
    --image "$registry_mirror_image" \
    --port "127.0.0.1:${local_registry_port}" >/dev/null
  local attempt
  for ((attempt = 0; attempt < 150; attempt++)); do
    curl -fsS "http://127.0.0.1:${local_registry_port}/v2/" >/dev/null 2>&1 && return 0
    sleep 0.2
  done
  printf 'ERROR: local k3d registry %s did not become ready on 127.0.0.1:%s\n' \
    "$local_registry_name" "$local_registry_port" >&2
  return 1
}

create_cluster() {
  if cluster_exists; then
    printf 'ERROR: cluster %s already exists; delete it or pass --cluster-name\n' "$cluster_name" >&2
    exit 2
  fi
  local image
  image=$(platform_k3s_image)
  printf 'Creating k3d cluster %s with %s\n' "$cluster_name" "$image"
  create_local_registry
  registry_mirrors_start
  registry_mirrors_k3s_config "localhost=http://k3d-${local_registry_name}:5000" >"$state_dir/registries.yaml"
  local mirror_args=()
  mapfile -t mirror_args < <(registry_mirrors_cluster_args)
  local etcd_args=() kubelet_args=() node_args=()
  mapfile -t etcd_args < <(platform_local_etcd_args)
  mapfile -t kubelet_args < <(platform_local_kubelet_args)
  [[ $three_nodes == false ]] || mapfile -t node_args < <(three_node_args)
  local ports api_port http_port https_port
  ports=$(free_ports 3)
  read -r api_port http_port https_port <<<"$ports"
  cluster_created=true
  create_k3d_cluster "$image" "$api_port" "$http_port" "$https_port" \
    --registry-config "$state_dir/registries.yaml" \
    --registry-use "k3d-${local_registry_name}:5000" \
    --k3s-arg "$kubelet_image_gc_arg" \
    --k3s-arg "$kubelet_sync_frequency_arg" \
    --k3s-arg "$etcd_no_fsync_arg" \
    --servers-memory "$server_memory" \
    "${node_args[@]}" \
    "${etcd_args[@]}" \
    "${kubelet_args[@]}" \
    "${mirror_args[@]}"
  k3d kubeconfig get "$cluster_name" >"$kubeconfig"
  chmod 0600 "$kubeconfig"
  wait_for_node_registration "$cluster_name"
  kubectl wait node --all --for=condition=Ready --timeout=5m >/dev/null
  platform_label_system_namespaces
}

# kubectl wait --all exits at once when no node has registered yet, and skips a node that comes later.
wait_for_node_registration() {
  local attempt registered=0
  for ((attempt = 0; attempt < node_registration_attempts; attempt++)); do
    registered=$(kubectl get nodes -o name 2>/dev/null | grep -c . || true)
    ((registered >= node_count)) && return 0
    sleep "$node_registration_poll_seconds"
  done
  if ((registered == 0)); then
    printf 'ERROR: no node registered in cluster %s\n' "$1" >&2
  else
    printf 'ERROR: %s of %s nodes registered in cluster %s\n' "$registered" "$node_count" "$1" >&2
  fi
  docker logs --tail 30 "k3d-$1-server-0" >&2 || true
  return 1
}

prepare_snapshot() {
  local tree=$state_dir/tree git_root=$state_dir/git image=$cluster_name-git-http
  mkdir -p "$tree" "$git_root"
  snapshot_tree "$repo_root" "$tree"
  (
    cd "$tree"
    git init -q -b main
    git add -A
    GIT_AUTHOR_DATE='2000-01-01T00:00:00Z' GIT_COMMITTER_DATE='2000-01-01T00:00:00Z' \
      git -c user.name='Baukit e2e' -c user.email='e2e@invalid' commit -q -m 'Baukit e2e snapshot'
  )
  git clone -q --bare "$tree" "$git_root/baukit.git"
  bash "$repo_root/scripts/docker-retry.sh" docker build -q -f "$platform_dir/local-git-http.Dockerfile" -t "$image" "$platform_dir" >/dev/null
}

start_snapshot() {
  local git_root=$state_dir/git image=$cluster_name-git-http gateway attempt
  gateway=$(k3d_gateway "$cluster_name")
  snapshot_container=$cluster_name-git
  docker rm -f -v "$snapshot_container" >/dev/null 2>&1 || true
  run_snapshot_container "$snapshot_container" "$image" "$git_root" "$snapshot_port" "$gateway" >/dev/null
  for ((attempt = 0; attempt < 100; attempt++)); do
    git ls-remote "http://$gateway:$snapshot_port/baukit.git" HEAD >/dev/null 2>&1 && return
    sleep 0.1
  done
  printf 'ERROR: snapshot server did not become ready; inspect docker logs %s\n' "$snapshot_container" >&2
  exit 1
}

serve_snapshot() {
  prepare_snapshot
  start_snapshot
}

build_echo_images() {
  local pids=() rc=0 pid
  bash "$repo_root/scripts/docker-retry.sh" docker build -q -t "$echo_image" "$e2e_dir/echo" >/dev/null &
  pids+=("$!")
  bash "$repo_root/scripts/docker-retry.sh" docker build -q -t "$echo_faulty_image" --build-arg ECHO_CONF=faulty.conf "$e2e_dir/echo" >/dev/null &
  pids+=("$!")
  bash "$repo_root/scripts/docker-retry.sh" docker build -q -t "$echo_fading_image" --build-arg ECHO_CONF=fading.conf "$e2e_dir/echo" >/dev/null &
  pids+=("$!")
  bash "$repo_root/scripts/docker-retry.sh" docker build -q -t "$web_image" "$e2e_dir/web" >/dev/null &
  pids+=("$!")
  for pid in "${pids[@]}"; do
    wait "$pid" || rc=1
  done
  ((rc == 0)) || return 1
  docker tag "$echo_image" "$echo_next_image"
}

push_built_echo_images() {
  local registry="127.0.0.1:${local_registry_port}" pids=() pushed=() img rc=0 pid
  for img in "$echo_image" "$echo_next_image" "$echo_faulty_image" "$echo_fading_image" "$web_image"; do
    local remote="$registry/${img#localhost/}"
    docker tag "$img" "$remote"
    pushed+=("$remote")
    docker push -q "$remote" >/dev/null &
    pids+=("$!")
  done
  for pid in "${pids[@]}"; do
    wait "$pid" || rc=1
  done
  docker image rm "${pushed[@]}" >/dev/null 2>&1 || true
  return "$rc"
}

push_echo_images() {
  build_echo_images
  push_built_echo_images
}

# Mints a genuine 10m SA token for keycloak-client-assertion before platform reconciliation so the
# expired-token check runs near expiry without waiting 10 minutes inside Chainsaw, then deletes the
# temporary namespace so no-secret and Helm install see a clean cluster.
premint_assertion_expiring_token() {
  selects_suite keycloak-client-assertion || return 0
  ! leaves_out keycloak || return 0
  local token_file=$state_dir/assertion-expiring-token
  kubectl create namespace keycloak-client-assertion >/dev/null
  kubectl -n keycloak-client-assertion create serviceaccount assertion >/dev/null
  (
    umask 077
    kubectl -n keycloak-client-assertion create token assertion \
      --audience http://keycloak.keycloak.svc.cluster.local:8080/realms/e2e \
      --duration 10m >"$token_file"
  )
  kubectl delete namespace keycloak-client-assertion --wait=true >/dev/null
  export BAUKIT_E2E_ASSERTION_EXPIRING_TOKEN=$token_file
}

maybe_start_shared_tenant_postgres() {
  ! leaves_out cnpg && ! leaves_out postgres && ! leaves_out tenant || return 0
  local need_shared=false need_failover=false
  if [[ -z $shared_pg_pid ]] && selects_suite node-drain; then
    need_shared=true
  fi
  if [[ -z $failover_pg_pid ]] && selects_suite postgres-failover; then
    need_failover=true
  fi
  [[ $need_shared == true || $need_failover == true ]] || return 0
  local pg_image tenant_ready
  pg_image=$(kubectl -n postgres get cluster postgres-cluster -o jsonpath='{.status.image}' 2>/dev/null || true)
  tenant_ready=$(kubectl -n flux-system get kustomizations.kustomize.toolkit.fluxcd.io e2e-tenant \
    -o jsonpath='{.status.conditions[?(@.type=="Ready")].status}' 2>/dev/null || true)
  [[ -n $pg_image && $tenant_ready == True ]] || return 0
  if [[ $need_shared == true ]]; then
    printf 'Pre-warming shared tenant CNPG cluster e2e-shared-postgres\n'
    "$e2e_dir/trace-fixture.sh" database e2e-tenant e2e-shared-postgres \
      >"$state_dir/shared-tenant-postgres.log" 2>&1 &
    shared_pg_pid=$!
  fi
  if [[ $need_failover == true ]]; then
    printf 'Pre-warming failover tenant CNPG cluster e2e-failover-postgres\n'
    "$e2e_dir/trace-fixture.sh" database e2e-tenant e2e-failover-postgres \
      >"$state_dir/failover-tenant-postgres.log" 2>&1 &
    failover_pg_pid=$!
  fi
}

apply_runtime_identity() {
  platform_runtime_identity e2e "$(openssl rand -hex 18)" "e2e-$(openssl rand -hex 6)" \
    "$(openssl rand -hex 18)" admin "$(openssl rand -hex 18)"
}

# The keycloak base reads these overlay-owned Secrets; the DatabaseRole of the postgres base reads the
# postgres copy, also in a run without keycloak.
apply_keycloak_identity() {
  local db_password namespace namespaces=(postgres)
  db_password=$(openssl rand -hex 18)
  if ! leaves_out keycloak; then
    platform_ensure_namespace keycloak
    namespaces+=(keycloak)
  fi
  for namespace in "${namespaces[@]}"; do
    platform_apply_secret "$namespace" keycloak-db-credentials --type=kubernetes.io/basic-auth \
      --from-literal=username=keycloak_owner --from-literal=password="$db_password"
  done
  ! leaves_out keycloak || return 0
  platform_apply_secret keycloak keycloak-bootstrap-admin \
    --from-literal=username=e2e-admin --from-literal=password="$(openssl rand -hex 18)"
  platform_apply_secret keycloak keycloak-realm-secrets \
    --from-literal=E2E_USER_PASSWORD="$(openssl rand -hex 18)"
}

# The platform is a dependsOn chain, and each hop otherwise waits the controllers' 30s default.
shorten_dependency_requeue() {
  local controller
  for controller in kustomize-controller helm-controller; do
    kubectl -n flux-system patch deployment "$controller" --type json -p \
      "[{\"op\":\"add\",\"path\":\"/spec/template/spec/containers/0/args/-\",\"value\":\"--requeue-dependency=${dependency_requeue}\"}]" \
      >/dev/null
  done
}

install_flux() {
  printf 'Installing Flux %s with the multi-tenancy lockdown\n' "$flux_version"
  flux_lockdown_render "$platform_dir" "$flux_version" | kubectl apply --server-side -f - >/dev/null
  kubectl label namespace flux-system --overwrite \
    pod-security.kubernetes.io/enforce=restricted \
    pod-security.kubernetes.io/enforce-version=v1.37 \
    pod-security.kubernetes.io/audit=restricted \
    pod-security.kubernetes.io/warn=restricted >/dev/null
  shorten_dependency_requeue
  flux_lockdown_wait
  flux_lockdown_verify "$platform_dir"
}

sample_stats() {
  local containers=()
  mapfile -t containers < <(docker ps -q --filter "label=k3d.cluster=$cluster_name")
  ((${#containers[@]})) || return 0
  while true; do
    printf '%s\n' "$(date -u +%FT%TZ)"
    docker stats --no-stream --format '{{.Name}} {{.CPUPerc}} {{.MemUsage}}' "${containers[@]}" || true
    sleep "$stats_interval_seconds"
  done >>"$artifacts_dir/docker-stats.log"
}

validate_without() {
  local rendered name
  rendered=$(kubectl kustomize "$overlay_dir")
  for name in "${without[@]}"; do
    if ! grep -Fqx "  name: $name" <<<"$rendered"; then
      printf 'ERROR: --without names no Kustomization in the overlay: %s\n' "$name" >&2
      exit 2
    fi
  done
}

# Needs the cluster: kubectl converts the YAML to JSON with the server's type mapping.
# Renders the overlay as a stream of JSON objects without the Kustomizations named in $without.
render_overlay() {
  kubectl kustomize "$overlay_dir" |
    kubectl create --dry-run=client --validate=false -o json -f - |
    python3 "$e2e_dir/without.py" "${without[@]}"
}

report_not_ready() {
  local unready namespace pod
  printf 'Flux objects that are not Ready:\n' >&2
  kubectl get kustomizations.kustomize.toolkit.fluxcd.io,helmreleases.helm.toolkit.fluxcd.io -A --no-headers \
    -o 'custom-columns=KIND:.kind,NAMESPACE:.metadata.namespace,NAME:.metadata.name,READY:.status.conditions[?(@.type=="Ready")].status,MESSAGE:.status.conditions[?(@.type=="Ready")].message' |
    awk '$4 != "True"' >&2 || true
  printf 'Pods that are not ready:\n' >&2
  unready=$(kubectl get pods -A --field-selector=status.phase!=Succeeded --no-headers \
    -o 'custom-columns=NAMESPACE:.metadata.namespace,NAME:.metadata.name,READY:.status.conditions[?(@.type=="Ready")].status,WAITING:.status.containerStatuses[*].state.waiting.reason,LAST_EXIT:.status.containerStatuses[*].lastState.terminated.reason,MESSAGE:.status.conditions[?(@.type=="PodScheduled")].message' |
    awk '$3 != "True"') || true
  printf '%s\n' "$unready" >&2
  while read -r namespace pod _; do
    [ -n "$pod" ] || continue
    kubectl -n "$namespace" logs "$pod" --all-containers --prefix --tail=20 </dev/null >&2 || true
    kubectl -n "$namespace" logs "$pod" --all-containers --prefix --tail=20 --previous </dev/null >&2 || true
  done <<<"$unready"
}

# Usage: flux_items_json <resource>. Prints the list as JSON, or nothing while the API server is
# unavailable, so a poll reads "not ready yet" and the overall deadline decides.
flux_items_json() {
  kubectl get "$1" -A -o json 2>/dev/null || true
}

# Prints the HelmReleases whose remediation retries are used up; Flux marks them Stalled.
stalled_releases() {
  flux_items_json helmreleases.helm.toolkit.fluxcd.io | python3 -c '
import json, sys
text = sys.stdin.read().strip()
for item in json.loads(text)["items"] if text else []:
    conditions = item.get("status", {}).get("conditions", [])
    if any(c["type"] == "Stalled" and c["status"] == "True" for c in conditions):
        print(item["metadata"]["namespace"] + "/" + item["metadata"]["name"])
'
}

# Prints the Kustomizations whose Ready=False reason will not clear on its own.
failed_kustomizations() {
  flux_items_json kustomizations.kustomize.toolkit.fluxcd.io | python3 -c '
import json, sys
text = sys.stdin.read().strip()
for item in json.loads(text)["items"] if text else []:
    for condition in item.get("status", {}).get("conditions", []):
        if condition["type"] == "Ready" and condition["status"] == "False" and condition.get(
            "reason"
        ) in ("ReconciliationFailed", "BuildFailed"):
            print(item["metadata"]["namespace"] + "/" + item["metadata"]["name"])
'
}

# Usage: persistent_failures <count-file> <failed names>. Bumps each name's streak, drops names that
# recovered, and prints the names failed for failed_poll_limit polls in a row.
persistent_failures() {
  local counts=$1 failed=$2 previous name streak
  previous=$(cat -- "$counts" 2>/dev/null || true)
  : >"$counts"
  while read -r name; do
    [[ -n $name ]] || continue
    streak=$(awk -v n="$name" '$1 == n {print $2}' <<<"$previous")
    streak=$((${streak:-0} + 1))
    printf '%s %s\n' "$name" "$streak" >>"$counts"
    ((streak >= failed_poll_limit)) && printf '%s\n' "$name"
  done <<<"$failed"
  return 0
}

wait_for_platform() {
  render_overlay | kubectl apply -f - >/dev/null
  flux reconcile source git baukit --namespace flux-system --timeout=2m >/dev/null
  printf 'Waiting up to %s for every Kustomization and HelmRelease\n' "$ready_timeout"
  local deadline=$((SECONDS + ${ready_timeout%m} * 60)) stalled failed counts=$state_dir/failed-polls
  until kubectl wait kustomizations.kustomize.toolkit.fluxcd.io -A --all \
    --for=condition=Ready --timeout="${ready_poll_seconds}s" >/dev/null 2>&1; do
    maybe_start_shared_tenant_postgres
    stalled=$(stalled_releases)
    failed=$(persistent_failures "$counts" "$(failed_kustomizations)")
    if [[ -n $stalled || -n $failed ]] || ((SECONDS >= deadline)); then
      [[ -n $stalled ]] && printf 'Stalled HelmReleases, retries exhausted:\n%s\n' "$stalled"
      [[ -n $failed ]] && printf 'Kustomizations failing for %s polls:\n%s\n' "$failed_poll_limit" "$failed"
      report_not_ready
      return 1
    fi
  done
  maybe_start_shared_tenant_postgres
  if ! kubectl wait helmreleases.helm.toolkit.fluxcd.io -A --all \
    --for=condition=Ready --timeout=5m >/dev/null; then
    report_not_ready
    return 1
  fi
}

run_tests() {
  local test_dir args=()
  for test_dir in "${test_dirs[@]}"; do
    args+=(--test-dir "$test_dir")
  done
  chainsaw test "${args[@]}" \
    --config "$e2e_dir/chainsaw-config.yaml" \
    --report-format JUNIT-TEST \
    --report-path "$artifacts_dir" \
    --report-name chainsaw-report
}

# Peak working set per container over the run, from the in-cluster Prometheus, for sizing
# memory requests and limits.
memory_peaks() {
  local pod
  pod=$(kubectl -n observability get pods -l app.kubernetes.io/name=prometheus \
    -o jsonpath='{.items[0].metadata.name}')
  kubectl -n observability exec "$pod" -c prometheus -- promtool query instant \
    http://localhost:9090 \
    "max by (namespace, pod, container) (max_over_time(container_memory_working_set_bytes{container!=\"\",container!=\"POD\"}[3h]))"
}

# Shows where the Flux workers wait when reconciliation stalls.
flux_goroutines() {
  local pod
  pod=$(kubectl -n flux-system get pods -l app=kustomize-controller -o jsonpath='{.items[0].metadata.name}')
  kubectl get --raw "/api/v1/namespaces/flux-system/pods/$pod:8080/proxy/debug/pprof/goroutine?debug=2"
}

restarted_containers() {
  python3 -c '
import json, sys
for pod in json.load(sys.stdin)["items"]:
    status = pod.get("status", {})
    for container in status.get("initContainerStatuses", []) + status.get("containerStatuses", []):
        if container.get("restartCount", 0) > 0:
            print(pod["metadata"]["namespace"], pod["metadata"]["name"], container["name"])
'
}

collect_artifacts() {
  printf 'Collecting artifacts into %s\n' "$artifacts_dir"
  kubectl get events -A --sort-by=.lastTimestamp >"$artifacts_dir/events.txt" 2>&1 || true
  kubectl get policyreports,clusterpolicyreports -A -o wide >"$artifacts_dir/policy-reports.txt" 2>&1 || true
  flux get all -A >"$artifacts_dir/flux-status.txt" 2>&1 || true
  kubectl get nodes,pods -A -o wide >"$artifacts_dir/pods.txt" 2>&1 || true
  kubectl get networkpolicies -A -o yaml >"$artifacts_dir/network-policies.yaml" 2>&1 || true
  kubectl get jobs -A -o yaml >"$artifacts_dir/jobs.yaml" 2>&1 || true
  kubectl get nodes,pods -A -o json >"$artifacts_dir/pods.json" 2>&1 || true
  memory_peaks >"$artifacts_dir/memory-peaks.txt" 2>&1 || true
  mkdir -p "$artifacts_dir/logs"
  local server=k3d-$cluster_name-server-0 namespace pod node
  docker logs --timestamps "$server" >"$artifacts_dir/logs/$server.log" 2>&1 || true
  docker exec "$server" ipset save >"$artifacts_dir/ipsets.txt" 2>&1 || true
  while read -r node; do
    docker logs --timestamps "$node" >"$artifacts_dir/logs/$node.log" 2>&1 || true
    docker exec "$node" ipset save >"$artifacts_dir/ipsets-$node.txt" 2>&1 || true
  done < <(docker ps --filter "label=k3d.cluster=$cluster_name" --filter label=k3d.role=agent --format '{{.Names}}')
  flux_goroutines >"$artifacts_dir/kustomize-controller-goroutines.txt" 2>&1 || true
  docker inspect --format '{{.RestartCount}}' "$server" >"$artifacts_dir/logs/$server.restart-count" 2>&1 || true
  while read -r namespace pod; do
    kubectl -n "$namespace" logs "$pod" --all-containers --prefix --tail=2000 \
      >"$artifacts_dir/logs/$namespace.$pod.log" 2>&1 || true
  done < <(kubectl get pods -A --no-headers -o custom-columns=NS:.metadata.namespace,NAME:.metadata.name)
  local container
  while read -r namespace pod container; do
    kubectl -n "$namespace" logs "$pod" -c "$container" --previous --tail=2000 \
      >"$artifacts_dir/logs/$namespace.$pod.$container.previous.log" 2>&1 || true
  done < <(kubectl get pods -A -o json | restarted_containers)
}

# Signs continuity/*.json for `baukit evidence` when BAUKIT_EVIDENCE_COSIGN_KEY names a cosign key.
sign_continuity_records() {
  local records=$artifacts_dir/continuity config_args=()
  [[ -d $records ]] || return 0
  if [[ -z ${BAUKIT_EVIDENCE_COSIGN_KEY:-} ]]; then
    printf 'Continuity records in %s stay unsigned; set BAUKIT_EVIDENCE_COSIGN_KEY to sign them\n' "$records"
    return 0
  fi
  [[ -z ${BAUKIT_EVIDENCE_SIGNING_CONFIG:-} ]] || config_args=(--signing-config "$BAUKIT_EVIDENCE_SIGNING_CONFIG")
  python3 "$e2e_dir/continuity.py" sign --dir "$records" --key "$BAUKIT_EVIDENCE_COSIGN_KEY" "${config_args[@]}"
}

main() {
  parse_args "$@"
  require_tools
  validate_without
  hold_heavy_slot "$e2e_dir/run.sh" "$@"
  take_cluster_lock
  rm -rf -- "$artifacts_dir"
  mkdir -p "$artifacts_dir"
  mkdir -p -- "$state_parent"
  state_dir=$(mktemp -d "$state_parent/run.XXXXXX")
  kubeconfig=$state_dir/kubeconfig
  export KUBECONFIG=$kubeconfig
  export BAUKIT_E2E_CLUSTER=$cluster_name
  export BAUKIT_E2E_ARTIFACTS=$artifacts_dir
  export BAUKIT_E2E_NODES=$node_count
  trap 'cleanup "$?"' EXIT
  trap 'cleanup 129' HUP
  trap 'cleanup 130' INT
  trap 'cleanup 143' TERM

  build_observe_cli
  started=$SECONDS
  if needs_trace_fixture; then
    printf 'Building the trace fixture images in background\n'
    CARGO_BUILD_JOBS="${BAUKIT_TRACE_BUILD_JOBS:-2}" \
      "$e2e_dir/trace-fixture.sh" build "$state_dir" \
      >"$state_dir/trace-fixture-build.log" 2>&1 &
    trace_build_pid=$!
    if [[ -z ${BAUKIT_CLI:-} || ! -x ${BAUKIT_CLI:-} ]]; then
      export BAUKIT_CLI=${TRACE_E2E_CLI_TARGET:-$repo_root/cli/target/trace-e2e}/debug/baukit
    fi
    export TLA2TOOLS_JAR=$tla2tools_jar
  fi
  prepare_snapshot >"$state_dir/snapshot-build.log" 2>&1 &
  snapshot_build_pid=$!
  build_echo_images >"$state_dir/echo-build.log" 2>&1 &
  echo_build_pid=$!
  create_cluster
  if ! wait "$snapshot_build_pid"; then
    cat "$state_dir/snapshot-build.log" >&2 || true
    return 1
  fi
  snapshot_build_pid=
  if ! wait "$echo_build_pid"; then
    cat "$state_dir/echo-build.log" >&2 || true
    return 1
  fi
  echo_build_pid=
  premint_assertion_expiring_token
  sample_stats &
  start_snapshot
  push_built_echo_images
  check_pod_security_default
  apply_runtime_identity
  apply_keycloak_identity
  install_flux
  wait_for_platform
  if [[ -n $shared_pg_pid ]]; then
    if ! wait "$shared_pg_pid"; then
      cat "$state_dir/shared-tenant-postgres.log" >&2 || true
      return 1
    fi
    shared_pg_pid=
  fi
  if [[ -n $failover_pg_pid ]]; then
    if ! wait "$failover_pg_pid"; then
      cat "$state_dir/failover-tenant-postgres.log" >&2 || true
      return 1
    fi
    failover_pg_pid=
  fi
  if [[ -n $trace_build_pid ]]; then
    if ! wait "$trace_build_pid"; then
      cat "$state_dir/trace-fixture-build.log" >&2 || true
      return 1
    fi
    trace_build_pid=
    "$e2e_dir/trace-fixture.sh" push "127.0.0.1:${local_registry_port}"
  fi
  printf 'Platform Ready after %ss\n' "$((SECONDS - started))"
  run_tests
  sign_continuity_records
  [[ $three_nodes == true ]] || kube_bench_report "$artifacts_dir" "k3d-$cluster_name-server-0"
  printf 'platform-e2e passed in %ss\n' "$((SECONDS - started))"
}

if [[ ${BASH_SOURCE[0]} == "$0" ]]; then
  main "$@"
fi
