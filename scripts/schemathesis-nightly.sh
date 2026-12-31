#!/bin/sh
# Fuzzes the generated platform fixture backend with Schemathesis: renders the fixture, builds its
# api and migrate binaries, starts its compose PostgreSQL, Redis and Keycloak, signs in the test
# user through the web client's PKCE flow and runs the stateless phases with a fixed seed against
# the backend's committed openapi.json. scripts/schemathesis/seed.sql gives that user the clients and
# pending actions that only an agent creates. scripts/schemathesis/api.toml fuzzes every operation but the
# account erasure, then scripts/schemathesis/erasure.toml erases the account and
# fuzzes the operations of the erasure. scripts/schemathesis/refusals.py lists the 400 answers that
# the schema cannot foretell.
# Reports land in .ci-gate/contract-fuzz/{api,erasure}/.
set -eu

schemathesis_image=schemathesis/schemathesis:4.35.3-trixie@sha256:ab1a3dcefa20ff1147f6e17a4263ae5c165d201a02f328cc4551e7281f4984e5
name=platform-fixture
api_port=8080
ops_port=9090
ready_timeout_seconds=120
hub_url=https://hub.invalid

seed=${BAUKIT_CONTRACT_FUZZ_SEED:-20261208}
max_examples=${BAUKIT_CONTRACT_FUZZ_EXAMPLES:-25}
phases=${BAUKIT_CONTRACT_FUZZ_PHASES:-examples,coverage,fuzzing}

env_prefix=$(printf %s "$name" | tr '[:lower:]-' '[:upper:]_')
database=$(printf %s "$name" | tr - _)

# No rate limits, because a 429 hides what the operation answers, and hub mode, because
# only a configured hub mounts the documented /platform/inbound route.
backend_environment() {
  export "${env_prefix}__DATABASE__URL=postgres://${database}_app:app@postgres:5432/$database"
  export "${env_prefix}__RATE_LIMIT__REDIS_URL=redis://redis:6379/"
  for scope in IDENTITY IP; do
    export "${env_prefix}__RATE_LIMIT__${scope}__ENABLED=false"
  done
  export "${env_prefix}__PLATFORM__HUB_ISSUER=$hub_url"
  export "${env_prefix}__PLATFORM__JWKS_URL=$hub_url/keys"
  export "${env_prefix}__PLATFORM__PRODUCT_ID=$database"
  export "${env_prefix}__PLATFORM__SOURCE_APP=identity_hub"
  export "${env_prefix}__PLATFORM__RECEIVER_SECRET=contract-fuzz-receiver-secret"
  export "${env_prefix}__PLATFORM_HUB__TICKET_URL=$hub_url/tickets"
  export "${env_prefix}__PLATFORM_HUB__SERVICE_TOKEN=contract-fuzz-service-token"
}

fuzz() {
  PYTHONPATH="$repo_root/scripts/schemathesis" \
    SCHEMATHESIS_HOOKS="$repo_root/scripts/schemathesis/hooks.py" \
    st --config-file "$repo_root/scripts/schemathesis/$1.toml" run "$fixture/backend/openapi.json" \
    --url "http://localhost:$api_port" \
    --header "Authorization: Bearer $token" \
    --phases "$phases" \
    --checks all \
    --seed "$seed" \
    --max-examples "$max_examples" \
    --workers 2 \
    --report junit,ndjson \
    --report-dir "$report_dir/$1" \
    --output-sanitize true
}

stop_api() {
  trap '' HUP INT TERM
  kill "$api_pid" 2>/dev/null || true
  wait "$api_pid" 2>/dev/null || true
}

migrate_inside() {
  backend_environment
  env "${env_prefix}__DATABASE__URL=postgres://app:app@postgres:5432/$database" "$1/migrate"
}

# Runs inside the Schemathesis container, which shares its network namespace with Keycloak, so
# the fixture's default issuer http://localhost:8081 resolves for the backend and the login alike.
run_inside() {
  repo_root=$1 fixture=$2 binaries=$3 report_dir=$4
  backend_environment
  "$binaries/api" >"$report_dir/api.log" 2>&1 &
  api_pid=$!
  trap stop_api EXIT
  python3 - "$ops_port" "$ready_timeout_seconds" <<'PY'
import sys
import time
import urllib.request

port, timeout = int(sys.argv[1]), float(sys.argv[2])
deadline = time.monotonic() + timeout
while time.monotonic() < deadline:
    try:
        with urllib.request.urlopen(f"http://localhost:{port}/readyz", timeout=2) as response:
            if response.status == 200:
                sys.exit(0)
    except OSError:
        pass
    time.sleep(0.5)
sys.exit("backend did not become ready")
PY
  token=$(python3 - "$repo_root" "$fixture" "$name" <<'PY'
import importlib.util
import sys
from pathlib import Path

repository, fixture, name = Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3]
sys.path.insert(0, str(repository / "scripts"))
spec = importlib.util.spec_from_file_location("smoke", repository / "scripts/mcp-remote-smoke.py")
smoke = importlib.util.module_from_spec(spec)
spec.loader.exec_module(smoke)
print(
    smoke.pkce_login(
        smoke.load_pkce(fixture),
        f"http://localhost:8081/realms/{name}",
        "http://localhost:5173/auth/callback",
        client_id=f"{name}-web",
        scope="openid profile email",
    )
)
PY
)
  status=0
  fuzz api || status=1
  fuzz erasure || status=1
  return "$status"
}

compose_override() {
  cat <<YAML
services:
  postgres:
    ports: !reset []
  redis:
    ports: !reset []
  keycloak:
    ports: !reset []
    network_mode: service:fuzz
    depends_on:
      fuzz:
        condition: service_started
    environment:
      KC_HTTP_PORT: "8081"
      JAVA_OPTS_KC_HEAP: "-Xms128m -Xmx512m"
      JAVA_OPTS_APPEND: "-XX:ActiveProcessorCount=2"
    cpus: 2
    mem_limit: 1g
  fuzz:
    image: $schemathesis_image
    entrypoint: [sleep, infinity]
    user: "$(id -u):$(id -g)"
    working_dir: "$fixture"
    environment:
      HOME: /tmp
      PYTHONDONTWRITEBYTECODE: "1"
    volumes:
      - "$repo_root:$repo_root:ro"
      - "$fixture:$fixture:ro"
      - "$binaries:$binaries:ro"
      - "$report_dir:$report_dir"
    cpus: 2
    mem_limit: 1g
YAML
}

compose() {
  docker compose --project-name "$project" --file "$fixture/compose.yaml" --file "$override" "$@"
}

start_stack() {
  bash scripts/docker-retry.sh docker compose --project-name "$project" \
    --file "$fixture/compose.yaml" --file "$override" \
    up --detach --wait postgres redis keycloak fuzz
}

remove_stack() {
  trap '' HUP INT TERM
  status=$1
  if ! in_own_session docker compose --project-name "$project" --file "$fixture/compose.yaml" \
    --file "$override" down --volumes --remove-orphans; then
    echo "schemathesis-nightly: the compose project $project was not removed" >&2
    [ "$status" -ne 0 ] || status=1
  fi
  trap - EXIT
  exit "$status"
}

run() {
  repo_root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
  cd "$repo_root"
  # shellcheck source=scripts/own-session.sh
  . scripts/own-session.sh
  fixture_parent=$repo_root/.generated-fixture/contract-fuzz
  fixture=$fixture_parent/$name
  target=$repo_root/.generated-fixture/target/contract-fuzz
  binaries=$target/debug
  report_dir=$repo_root/.ci-gate/contract-fuzz

  cargo build --manifest-path cli/Cargo.toml --bin baukit
  rm -rf "$fixture_parent" "$report_dir"
  mkdir -p "$fixture_parent" "$report_dir"
  cli/target/debug/baukit new "$name" --backend --platform --worker --web --auth oidc \
    --dir "$fixture_parent" --baukit-path rust
  CARGO_TARGET_DIR=$target cargo build --manifest-path "$fixture/backend/Cargo.toml" \
    -p "$name-bin" --bin api --bin migrate

  override=$fixture_parent/override.yaml
  project=baukit-contract-fuzz-$$-$(od -An -N4 -tx1 /dev/urandom | tr -d '[:space:]')
  compose_override >"$override"
  trap 'remove_stack "$?"' EXIT
  trap 'remove_stack 129' HUP
  trap 'remove_stack 130' INT
  trap 'remove_stack 143' TERM
  start_stack
  compose exec --no-TTY fuzz sh "$repo_root/scripts/schemathesis-nightly.sh" --migrate "$binaries"
  compose exec --no-TTY postgres psql --quiet --set ON_ERROR_STOP=1 --username app \
    --dbname "$database" <"$repo_root/scripts/schemathesis/seed.sql"
  compose exec --no-TTY --env "BAUKIT_CONTRACT_FUZZ_SEED=$seed" \
    --env "BAUKIT_CONTRACT_FUZZ_EXAMPLES=$max_examples" --env "BAUKIT_CONTRACT_FUZZ_PHASES=$phases" \
    fuzz sh "$repo_root/scripts/schemathesis-nightly.sh" --inside \
    "$repo_root" "$fixture" "$binaries" "$report_dir"
}

case "${1:-}" in
  --inside) shift; run_inside "$@" ;;
  --migrate) shift; migrate_inside "$@" ;;
  "") run ;;
  *) echo "usage: scripts/schemathesis-nightly.sh" >&2; exit 2 ;;
esac
