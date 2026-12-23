#!/usr/bin/env bash
# Read-only access to the observability stack for people and agents.
#
#   observe-forward.sh provision        ensure the Grafana Viewer service account and its token Secret
#   observe-forward.sh [--env-file F] [--free-ports]
#                                       provision, port-forward the stack to localhost and print the
#                                       environment `baukit observe` and mcp-grafana read; runs until
#                                       interrupted. --free-ports picks unused local ports instead of
#                                       9090, 9093, 3100, 3200 and 3000
#
# The token lives in Secret observability/grafana-agent-viewer (key token). Grafana keeps its database
# on an emptyDir, so a restarted Grafana forgets the account; provision checks the stored token and
# mints a new one when Grafana rejects it.
set -euo pipefail

platform_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
repo_root=$(cd -- "$platform_dir/../.." && pwd)
# shellcheck source=deploy/lib/tools.sh
. "$repo_root/deploy/lib/tools.sh"
# shellcheck source=deploy/platform/runtime-identity.sh
source "$platform_dir/runtime-identity.sh"

namespace=observability
account_name=baukit-agent
token_secret=grafana-agent-viewer
admin_secret=grafana-admin
grafana_service=kube-prometheus-stack-grafana
state_dir=${BAUKIT_OBSERVE_STATE_DIR:-${XDG_STATE_HOME:-$HOME/.local/state}/baukit-observe}
ready_attempts=60
# local port, service, service port, environment variable
forwards=(
  "9090 kube-prometheus-stack-prometheus 9090 BAUKIT_PROMETHEUS_URL"
  "9093 kube-prometheus-stack-alertmanager 9093 BAUKIT_ALERTMANAGER_URL"
  "3100 loki-gateway 80 BAUKIT_LOKI_URL"
  "3200 tempo 3200 BAUKIT_TEMPO_URL"
  "3000 $grafana_service 80 GRAFANA_URL"
)
pids=()
work_dir=

usage() {
  sed -n '2,14p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//' >&2
  exit 2
}

cleanup() {
  trap '' HUP INT TERM
  local running
  mapfile -t running < <(jobs -p)
  ((${#running[@]} == 0)) || {
    kill "${running[@]}" 2>/dev/null || true
    wait "${running[@]}" 2>/dev/null || true
  }
  [[ -z $work_dir ]] || rm -rf -- "$work_dir"
}

cleanup_and_exit() {
  cleanup
  trap - EXIT
  exit "$1"
}

free_port() {
  python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])'
}

secret_value() {
  kubectl -n "$namespace" get secret "$1" -o "jsonpath={.data.$2}" 2>/dev/null | base64 -d
}

# Usage: port_forward LOCAL_PORT SERVICE SERVICE_PORT. Waits until the local port answers.
port_forward() {
  local attempt
  kubectl -n "$namespace" port-forward --address 127.0.0.1 "svc/$2" "$1:$3" >/dev/null 2>&1 &
  pids+=("$!")
  for ((attempt = 0; attempt < ready_attempts; attempt++)); do
    if (exec 3<>"/dev/tcp/127.0.0.1/$1") 2>/dev/null; then
      return 0
    fi
    kill -0 "${pids[-1]}" 2>/dev/null || break
    sleep 1
  done
  printf 'ERROR: port-forward to %s/%s on 127.0.0.1:%s did not come up\n' "$namespace" "$2" "$1" >&2
  return 1
}

# Usage: grafana_admin METHOD PATH [JSON]. Admin credentials go to curl in a 0600 config file, not argv.
grafana_admin() {
  local args=(-fsS -K "$work_dir/admin.curl" -X "$1" -H 'Content-Type: application/json')
  [[ $# -lt 3 ]] || args+=(--data-binary "$3")
  curl "${args[@]}" "$grafana_url$2"
}

token_works() {
  [[ -s $work_dir/token ]] || return 1
  printf 'header = "Authorization: Bearer %s"\n' "$(cat "$work_dir/token")" >"$work_dir/token.curl"
  curl -fsS -o /dev/null -K "$work_dir/token.curl" "$grafana_url/api/search?limit=1"
}

account_id() {
  grafana_admin GET "/api/serviceaccounts/search?query=$account_name" |
    python3 -c 'import json, sys
name = sys.argv[1]
print(next((str(a["id"]) for a in json.load(sys.stdin)["serviceAccounts"] if a["name"] == name), ""))' "$account_name"
}

mint_token() {
  local id
  id=$(account_id)
  if [[ -z $id ]]; then
    id=$(grafana_admin POST /api/serviceaccounts "{\"name\":\"$account_name\",\"role\":\"Viewer\"}" |
      python3 -c 'import json, sys; print(json.load(sys.stdin)["id"])')
  fi
  grafana_admin POST "/api/serviceaccounts/$id/tokens" "{\"name\":\"$account_name-$(date +%s)\"}" |
    python3 -c 'import json, sys; sys.stdout.write(json.load(sys.stdin)["key"])' >"$work_dir/token"
  platform_apply_secret "$namespace" "$token_secret" --from-file=token="$work_dir/token"
  printf 'Stored a new Grafana Viewer token in Secret %s/%s\n' "$namespace" "$token_secret" >&2
}

provision() {
  secret_value "$token_secret" token >"$work_dir/token" || true
  token_works && return 0
  {
    printf 'user = "%s:%s"\n' "$(secret_value "$admin_secret" admin-user)" \
      "$(secret_value "$admin_secret" admin-password)"
  } >"$work_dir/admin.curl"
  mint_token
  token_works || {
    printf 'ERROR: Grafana rejects the new %s token\n' "$account_name" >&2
    return 1
  }
}

# Usage: write_env FILE. The token stays in a 0600 file; the environment names only its path.
write_env() {
  local forward port service service_port variable token_file=$state_dir/grafana-token
  install -m 0600 "$work_dir/token" "$token_file"
  for forward in "${forwards[@]}"; do
    read -r port service service_port variable <<<"$forward"
    printf 'export %s=http://127.0.0.1:%s\n' "$variable" "$port"
  done >"$1"
  printf 'export GRAFANA_SERVICE_ACCOUNT_TOKEN_FILE=%s\n' "$token_file" >>"$1"
}

main() {
  local mode=forward env_file="" free_ports=false
  while [[ $# -gt 0 ]]; do
    case $1 in
      provision) mode=provision; shift ;;
      --env-file) env_file=${2:?--env-file needs a path}; shift 2 ;;
      --free-ports) free_ports=true; shift ;;
      *) usage ;;
    esac
  done
  baukit_use_tools "$repo_root" kubectl
  mkdir -p "$state_dir"
  chmod 0700 "$state_dir"
  work_dir=$(mktemp -d "$state_dir/run.XXXXXX")
  trap cleanup EXIT
  trap 'cleanup_and_exit 129' HUP
  trap 'cleanup_and_exit 130' INT
  trap 'cleanup_and_exit 143' TERM

  local forward port service service_port variable
  if [[ $mode == provision ]]; then
    grafana_url=http://127.0.0.1:$(free_port)
    port_forward "${grafana_url##*:}" "$grafana_service" 80
    provision
    return
  fi
  local index
  for index in "${!forwards[@]}"; do
    read -r port service service_port variable <<<"${forwards[index]}"
    [[ $free_ports == false ]] || port=$(free_port)
    forwards[index]="$port $service $service_port $variable"
    [[ $variable != GRAFANA_URL ]] || grafana_url=http://127.0.0.1:$port
    port_forward "$port" "$service" "$service_port"
  done
  provision
  write_env "${env_file:-$work_dir/env}"
  cat "${env_file:-$work_dir/env}"
  printf 'Forwarding until interrupted. Grafana answers as the Viewer account %s.\n' "$account_name" >&2
  wait -n "${pids[@]}" || true
  printf 'ERROR: a port-forward exited\n' >&2
  return 1
}

main "$@"
