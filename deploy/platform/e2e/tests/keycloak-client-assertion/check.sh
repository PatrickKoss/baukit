#!/usr/bin/env bash
# Runs one check of client_assertion.py against a port-forward to Keycloak, with the token the chart
# projects into the API pod.
#   check.sh grants | expired
#   check.sh denied sub SERVICE_ACCOUNT AUDIENCE | denied aud SERVICE_ACCOUNT AUDIENCE
set -euo pipefail

suite_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
issuer=http://keycloak.keycloak.svc.cluster.local:8080/realms/e2e
port_forward_seconds=30
work=$(mktemp -d)

clean_up() {
  trap '' HUP INT TERM
  local running
  mapfile -t running < <(jobs -p)
  ((${#running[@]} == 0)) || {
    kill "${running[@]}" 2>/dev/null || true
    wait "${running[@]}" 2>/dev/null || true
  }
  rm -rf -- "$work"
}
clean_up_and_exit() {
  clean_up
  trap - EXIT
  exit "$1"
}
trap clean_up EXIT
trap 'clean_up_and_exit 129' HUP
trap 'clean_up_and_exit 130' INT
trap 'clean_up_and_exit 143' TERM

# Usage: forward NAMESPACE TARGET PORT. Sets $forwarded_url.
forward() {
  local log=$work/forward-$3.log port='' deadline
  kubectl -n "$1" port-forward "$2" ":$3" >"$log" 2>&1 &
  deadline=$((SECONDS + port_forward_seconds))
  until port=$(sed -n 's/^Forwarding from 127\.0\.0\.1:\([0-9]*\) .*/\1/p' "$log" | head -n 1) && [[ -n $port ]]; do
    if ((SECONDS >= deadline)); then
      printf 'port-forward to %s never started\n' "$2" >&2
      cat "$log" >&2
      exit 1
    fi
    sleep 1
  done
  forwarded_url=http://127.0.0.1:$port
}

check() {
  local name=$1
  shift
  python3 "$suite_dir/../../client_assertion.py" --client-id e2e-assertion "$name" \
    --keycloak-url "$keycloak_url" --issuer "$issuer" --token-file "$work/token" "$@"
}

umask 077
forward keycloak svc/keycloak 8080
keycloak_url=$forwarded_url
forward "$NAMESPACE" deployment/assertion-api 9090
curl -sSf -o "$work/token" "$forwarded_url/projected-token"

case ${1:-} in
  grants)
    kubectl -n keycloak get secret keycloak-realm-secrets -o 'jsonpath={.data.E2E_USER_PASSWORD}' |
      base64 -d >"$work/password"
    check grants --username e2e-user --password-file "$work/password" \
      --redirect-uri https://e2e.lab.example.test/assertion/callback
    ;;
  denied)
    kubectl -n "$NAMESPACE" create token "$3" --audience "$4" --duration 10m >"$work/denied"
    check denied --denied-token-file "$work/denied" --claim "$2"
    ;;
  expired)
    token_file=$work/token
    if [[ -n ${BAUKIT_E2E_ASSERTION_EXPIRING_TOKEN:-} && -r $BAUKIT_E2E_ASSERTION_EXPIRING_TOKEN ]]; then
      if python3 - "$BAUKIT_E2E_ASSERTION_EXPIRING_TOKEN" <<'PY'; then
import base64, json, sys, time
token = open(sys.argv[1], encoding="utf-8").read().strip()
parts = token.split(".")
payload = json.loads(base64.urlsafe_b64decode(parts[1] + "=" * (-len(parts[1]) % 4)))
sys.exit(0 if payload.get("exp", 0) - time.time() >= 15 else 1)
PY
        token_file=$BAUKIT_E2E_ASSERTION_EXPIRING_TOKEN
      fi
    fi
    python3 "$suite_dir/../../client_assertion.py" --client-id e2e-assertion expired \
      --keycloak-url "$keycloak_url" --issuer "$issuer" --token-file "$token_file"
    ;;
  *)
    printf 'usage: %s grants | denied CLAIM SERVICE_ACCOUNT AUDIENCE | expired\n' "${0##*/}" >&2
    exit 2
    ;;
esac
