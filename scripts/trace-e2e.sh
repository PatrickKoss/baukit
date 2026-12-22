#!/usr/bin/env bash
# Runs a generated product's Compose `trace` profile through one TLA+ trace scenario and checks the
# traces with `baukit models trace --collect`. See docs/guide/jobs.md.
#
#   scripts/trace-e2e.sh fixture PARENT NAME
#   scripts/trace-e2e.sh platform-fixture PARENT NAME
#   scripts/trace-e2e.sh suite-link-fixture PARENT NAME
#   scripts/trace-e2e.sh backend-fixture PARENT NAME
#   scripts/trace-e2e.sh images FIXTURE REPOSITORY TAG
#   scripts/trace-e2e.sh run FIXTURE OUT SCENARIO [REVERT]
#   scripts/trace-e2e.sh revert NAME RUST_DIR
#
# fixture generates PARENT/NAME with --backend --worker --web --auth oidc and builds its web/dist, which the
# Playwright scenarios serve. TRACE_E2E_PORT_OFFSET shifts the host ports of every generated product, so
# products with different offsets run side by side.
# platform-fixture does the same with --platform added; only suite-peer-leaves and membership-cache run against it.
# suite-link-fixture generates two platform products, PARENT/NAME and PARENT/NAME-peer, and adds suite
# linking to both; suite-link and the scenarios of a backend without a browser run against PARENT/NAME.
# backend-fixture generates --backend --worker only, for platform-e2e. images builds FIXTURE's api,
# worker and migrate images with the trace feature as REPOSITORY, REPOSITORY-worker and
# REPOSITORY-migrate, all tagged TAG.
# FIXTURE is a product generated that way. SCENARIO is one of: stack, two-workers, worker-kill,
# pg-restart, f05, refresh-cancel, sync, delete-during-sync, suite-peer-leaves, membership-cache,
# suite-link, fixture-gate. fixture-gate runs against any backend fixture, with or without auth and
# workers. REVERT puts a fixed design back into a copy of rust/ before the build. Each belongs to one
# scenario and one model:
#   joblease-attempt         f05                 JobLease (F-05)
#   bff-inline-refresh       refresh-cancel      BffSessionFamily
#   erasure-any-not-found    delete-during-sync  ErasureSaga (F-40)
#   erasure-lock-free-guard  delete-during-sync  ErasureSaga (F-42)
#   membership-no-epoch      membership-cache    MembershipCache
#   suitelink-fresh-prepare  suite-link          SuiteLink
# The checkout is never changed.
#
# Exit status of run. The last line names the same result as `result=`:
#   0  without REVERT: the scenario passed, its fault happened and every trace is accepted
#      with REVERT: collect rejected a trace of the revert's model
#   1  the scenario failed, or its fault did not happen
#   2  usage or setup error, or collect gave no verdict
#   3  a model the scenario needs has no accepted trace
#   4  collect rejected a trace
#   5  with REVERT: the scenario passed and collect accepted every trace
# A failed scenario leaves the service logs and the Playwright report in OUT.
set -euo pipefail

REPO=$(cd "$(dirname "$0")/.." && pwd)
SCENARIOS="stack two-workers worker-kill pg-restart f05 refresh-cancel sync delete-during-sync suite-peer-leaves membership-cache suite-link fixture-gate"
REVERTS="joblease-attempt bff-inline-refresh erasure-any-not-found erasure-lock-free-guard membership-no-epoch suitelink-fresh-prepare"
DRAIN_SECONDS=180
EXIT_SCENARIO=1
EXIT_SETUP=2
EXIT_NO_TRACE=3
EXIT_REJECTED=4
EXIT_NOT_REJECTED=5
WAIT_SECONDS=120
KILL_ATTEMPTS=40
REFRESH_CANCEL_REQUEST_TIMEOUT=3
REFRESH_CANCEL_STATEMENT_TIMEOUT=2
# Longer than the request timeout, shorter than the 10 s IdP timeout.
REFRESH_CANCEL_IDP_HOLD=6
# One row a page, so every pull of the sync scenario crosses page boundaries.
SYNC_PAGE=1
ADMIN_PROXY_PORT=8099
PROXY_IMAGE=python:3.15.3-alpine3.25@sha256:13776e2caf0d34b5e76aedb7cec8682d4912b694e2cfda15ec7391124c1d211b
# Not cli/target: build_cli builds without the compiler wrapper, and the gate's other lanes build cli/target with it.
CLI_TARGET=${TRACE_E2E_CLI_TARGET:-$REPO/cli/target/trace-e2e}

PORT_FLAGS=()
[ -z "${TRACE_E2E_PORT_OFFSET:-}" ] || PORT_FLAGS=(--port-offset "$TRACE_E2E_PORT_OFFSET")

usage() {
  sed -n '4,/^set /p' "$0" | sed -n 's/^# \{0,1\}//p' >&2
  exit 2
}

contains() {
  case " $1 " in *" $2 "*) return 0 ;; esac
  return 1
}

# F-05: a lease names only its worker. The runner of that time had no local lease deadline either. Today's
# runner drops a handler at that deadline, before it could complete a lost attempt, so the revert moves it away.
revert_joblease_attempt() {
  local store=$1/crates/baukit-jobs/src/store attempt=$1/crates/baukit-jobs/src/runner/attempt.rs
  sed -i 's/timeout_at(expires_at, renewal)/timeout_at(expires_at + Duration::from_secs(3600), renewal)/' "$attempt"
  grep -qF 'timeout_at(expires_at + Duration::from_secs(3600), renewal)' "$attempt" || return 1
  sed -i -E "s/attempts = (\\\$[0-9]+)/\\1 = \\1/g; s/AND attempts = \",/AND \",/; s/\\\$attempt\$/\\\$attempt, \" = \", \\\$attempt/" \
    "$store/lease.rs" "$store.rs"
  ! grep -q 'attempts = \$' "$store/lease.rs" "$store.rs"
}

revert_bff_inline_refresh() {
  local rotation=$1/crates/baukit-auth/src/browser_session/service/rotation.rs
  perl -0pi -e 's/tokio::spawn\(refresh\.instrument\(Span::none\(\)\)\);/refresh.instrument(Span::none()).await;/' "$rotation"
  grep -q 'refresh.instrument(Span::none()).await;' "$rotation"
}

# F-40: a bare 404 from the IdP counts as a deleted account.
revert_erasure_any_not_found() {
  local kernel=$1/crates/baukit-erasure/src/kernel.rs
  perl -0pi -e 's/if status == NOT_FOUND && body_says_missing \{\n(\s*)return Ok\(\(\)\);/if status == NOT_FOUND {\n$1return Ok(());/' \
    "$kernel"
  grep -q 'if status == NOT_FOUND {' "$kernel"
}

# F-42: the request checks the fence without the subject lock.
revert_erasure_lock_free_guard() {
  local scoped=$1/crates/baukit-erasure/src/postgres/scoped.rs
  perl -pi -e 's/SELECT pg_try_advisory_xact_lock\(\$1\),/SELECT \$1::bigint IS NOT NULL,/;
    s/now\(\) FROM pg_advisory_xact_lock\(\$1\)/now() WHERE \$1::bigint IS NOT NULL/' "$scoped"
  [ "$(grep -c '::bigint IS NOT NULL' "$scoped")" = 2 ]
}

# A hub read stores its answer even when an eviction overtook it.
revert_membership_no_epoch() {
  local plan=$1/crates/baukit-suite/src/platform/plan_organization.rs
  sed -i 's/if members\.epoch(&key) != started {/if false \&\& members.epoch(\&key) != started {/' "$plan"
  grep -q 'if false && members.epoch(&key) != started {' "$plan"
}

# Every complete prepares its own link id and secret instead of the one the request stored.
revert_suitelink_fresh_prepare() {
  local src=$1/crates/baukit-suite/src
  sed -i 's/if let Some(exchange) = &request\.exchange {/if let Some(exchange) = None::<\&PreparedExchange> {/' \
    "$src/services/link.rs"
  sed -i '/UPDATE suite_link_requests SET initiator_link_id=/s/ AND initiator_link_id IS NULL//' \
    "$src/adapters/postgres/mod.rs"
  grep -q 'Some(exchange) = None::<&PreparedExchange> {' "$src/services/link.rs" \
    && ! grep -q 'SET initiator_link_id=.*AND initiator_link_id IS NULL' "$src/adapters/postgres/mod.rs"
}

# Prints the scenario and the model of a revert.
revert_target() {
  case $1 in
    joblease-attempt) echo "f05 JobLease" ;;
    bff-inline-refresh) echo "refresh-cancel BffSessionFamily" ;;
    erasure-any-not-found | erasure-lock-free-guard) echo "delete-during-sync ErasureSaga" ;;
    membership-no-epoch) echo "membership-cache MembershipCache" ;;
    suitelink-fresh-prepare) echo "suite-link SuiteLink" ;;
  esac
}

apply_revert() {
  local name=$1 rust=$2
  contains "$REVERTS" "$name" || { echo "unknown revert $name (one of: $REVERTS)" >&2; exit 2; }
  local applied=0
  case $name in
    joblease-attempt) revert_joblease_attempt "$rust" || applied=$? ;;
    bff-inline-refresh) revert_bff_inline_refresh "$rust" || applied=$? ;;
    erasure-any-not-found) revert_erasure_any_not_found "$rust" || applied=$? ;;
    erasure-lock-free-guard) revert_erasure_lock_free_guard "$rust" || applied=$? ;;
    membership-no-epoch) revert_membership_no_epoch "$rust" || applied=$? ;;
    suitelink-fresh-prepare) revert_suitelink_fresh_prepare "$rust" || applied=$? ;;
  esac
  if [ "$applied" != 0 ]; then
    echo "revert $name did not apply to $rust; the fixed code moved" >&2
    exit 2
  fi
}

cli_bin() {
  if [ -n "${BAUKIT_CLI:-}" ] && [ -x "$BAUKIT_CLI" ]; then
    printf '%s\n' "$BAUKIT_CLI"
    return 0
  fi
  printf '%s\n' "$CLI_TARGET/debug/baukit"
}

# The global cargo wrapper can keep serving a CLI whose include_dir! holds old templates, so the CLI
# builds without a wrapper. cli/build.rs watches templates/, so cargo rebuilds it when they change.
build_cli() {
  if [ -n "${BAUKIT_CLI:-}" ] && [ -x "$BAUKIT_CLI" ]; then
    return 0
  fi
  RUSTC_WRAPPER='' cargo build --manifest-path "$REPO/cli/Cargo.toml" --bin baukit --target-dir "$CLI_TARGET"
}

generate_fixture() {
  local parent=$1 name=$2 baukit
  build_cli
  baukit=$(cli_bin)
  mkdir -p "$parent"
  rm -rf "${parent:?}/${name:?}"
  "$baukit" new "$name" --backend --worker --web --auth oidc "${PORT_FLAGS[@]}" --dir "$parent" --baukit-path "$REPO/rust"
  if [ "${BAUKIT_TYPESCRIPT_BUILT:-0}" != 1 ]; then
    corepack pnpm --dir "$REPO/typescript" install --frozen-lockfile
    "$REPO/scripts/build-fixture-ts-packages.sh"
  fi
  corepack pnpm --dir "$parent/$name/web" install --frozen-lockfile
  corepack pnpm --dir "$parent/$name/web" build
  corepack pnpm --dir "$parent/$name/web" exec playwright install chromium
}

# The platform flavor of the generated-fixture gate. The web client is generated but not installed:
# its scenarios drive only the backend.
generate_platform_fixture() {
  local parent=$1 name=$2 baukit
  build_cli
  baukit=$(cli_bin)
  mkdir -p "$parent"
  rm -rf "${parent:?}/${name:?}"
  "$baukit" new "$name" --backend --platform --worker --web --auth oidc "${PORT_FLAGS[@]}" --dir "$parent" \
    --baukit-path "$REPO/rust"
}

generate_backend_fixture() {
  local parent=$1 name=$2 baukit
  build_cli
  baukit=$(cli_bin)
  mkdir -p "$parent"
  rm -rf "${parent:?}/${name:?}"
  "$baukit" new "$name" --backend --worker "${PORT_FLAGS[@]}" --dir "$parent" --baukit-path "$REPO/rust"
}

# Copies rust/ into the fixture, because the image build context must hold the path dependencies.
copy_baukit_rust() {
  rm -rf "$1/baukit-rust"
  rsync -a --exclude target "$REPO/rust/" "$1/baukit-rust/"
}

build_images() {
  local fixture=$1 repository=$2 tag=$3 bake_file status=0
  copy_baukit_rust "$fixture"
  bake_file=$(mktemp "${TMPDIR:-/tmp}/trace-e2e-bake.XXXXXX.json")
  trap 'rm -f -- "${bake_file:-}"' EXIT INT TERM
  python3 - "$fixture" "$repository" "$tag" "$REPO/rust" \
    "${BAUKIT_BUILDKIT_CACHE_FROM:-}" "${BAUKIT_BUILDKIT_CACHE_TO:-}" "${CARGO_BUILD_JOBS:-}" >"$bake_file" <<'PY'
import json
import sys

fixture, repository, tag, baukit_destination, cache_from, cache_to, cargo_build_jobs = sys.argv[1:8]
SHARED_CACHE_SUFFIX = "trace-fixture"


def shared_cache(spec: str) -> str:
    parts = [part.strip() for part in spec.split(",") if part.strip()]
    kind = next((part.split("=", 1)[1] for part in parts if part.startswith("type=")), "")
    if kind == "gha":
        for idx, part in enumerate(parts):
            if part.startswith("scope="):
                if not part.endswith(f"-{SHARED_CACHE_SUFFIX}"):
                    parts[idx] = f"{part}-{SHARED_CACHE_SUFFIX}"
                return ",".join(parts)
        parts.append(f"scope={SHARED_CACHE_SUFFIX}")
        return ",".join(parts)
    if kind == "local":
        updated = False
        for idx, part in enumerate(parts):
            if part.startswith(("src=", "dest=")):
                key, value = part.split("=", 1)
                parts[idx] = f"{key}={value.rstrip('/')}/{SHARED_CACHE_SUFFIX}"
                updated = True
        if updated:
            return ",".join(parts)
    if kind == "registry":
        for idx, part in enumerate(parts):
            if part.startswith("ref="):
                key, value = part.split("=", 1)
                parts[idx] = f"{key}={value}-{SHARED_CACHE_SUFFIX}"
                return ",".join(parts)
    return spec


build_args = {
    "BAUKIT_TRACE_VALIDATION": "1",
    "BACKEND_CONTEXT": "backend",
    "LIMITS_FILE": "limits.json",
    "BAUKIT_CONTEXT": "baukit-rust",
    "BAUKIT_DESTINATION": baukit_destination,
}
if cargo_build_jobs:
    build_args["CARGO_BUILD_JOBS"] = cargo_build_jobs

shared_from = [shared_cache(cache_from)] if cache_from else None
shared_to = [shared_cache(cache_to)] if cache_to else None

targets = {}
for name in ("api", "worker", "migrate"):
    image = repository if name == "api" else f"{repository}-{name}"
    entry = {
        "context": fixture,
        "dockerfile": "backend/Dockerfile",
        "target": name,
        "tags": [f"{image}:{tag}"],
        "args": dict(build_args),
    }
    if shared_from:
        entry["cache-from"] = list(shared_from)
    if shared_to and name == "api":
        entry["cache-to"] = list(shared_to)
    targets[name] = entry

json.dump({"group": {"default": {"targets": ["api", "worker", "migrate"]}}, "target": targets}, sys.stdout, indent=2)
sys.stdout.write("\n")
PY
  docker buildx bake --file "$bake_file" --allow="fs.read=$fixture" --load default || status=$?
  rm -f -- "$bake_file"
  trap - EXIT INT TERM
  return "$status"
}

if [ "${1:-}" = backend-fixture ]; then
  [ $# -eq 3 ] || usage
  generate_backend_fixture "$2" "$3"
  exit 0
fi
if [ "${1:-}" = images ]; then
  [ $# -eq 4 ] || usage
  build_images "$(cd "$2" && pwd)" "$3" "$4"
  exit 0
fi
if [ "${1:-}" = platform-fixture ]; then
  [ $# -eq 3 ] || usage
  generate_platform_fixture "$2" "$3"
  exit 0
fi
if [ "${1:-}" = suite-link-fixture ]; then
  [ $# -eq 3 ] || usage
  generate_platform_fixture "$2" "$3"
  generate_platform_fixture "$2" "$3-peer"
  for product in "$2/$3" "$2/$3-peer"; do
    python3 "$REPO/scripts/suite_link_e2e.py" overlay "$product"
    # The image builds with --locked, and the overlay's features add dependencies.
    cargo metadata --format-version 1 --manifest-path "$product/backend/Cargo.toml" >/dev/null
  done
  exit 0
fi
if [ "${1:-}" = fixture ]; then
  [ $# -eq 3 ] || usage
  generate_fixture "$2" "$3"
  exit 0
fi
if [ "${1:-}" = revert ]; then
  [ $# -eq 3 ] || usage
  apply_revert "$2" "$3"
  exit 0
fi
[ "${1:-}" = run ] && [ $# -ge 4 ] && [ $# -le 5 ] || usage
FIXTURE=$(cd "$2" && pwd)
mkdir -p "$3"
OUT=$(cd "$3" && pwd)
SCENARIO=$4
REVERT=${5:-}
contains "$SCENARIOS" "$SCENARIO" || { echo "unknown scenario $SCENARIO (one of: $SCENARIOS)" >&2; exit 2; }
[ -z "$REVERT" ] || contains "$REVERTS" "$REVERT" || { echo "unknown revert $REVERT (one of: $REVERTS)" >&2; exit 2; }
REVERT_MODEL=
if [ -n "$REVERT" ]; then
  read -r revert_scenario REVERT_MODEL <<<"$(revert_target "$REVERT")"
  [ "$SCENARIO" = "$revert_scenario" ] \
    || { echo "revert $REVERT belongs to scenario $revert_scenario, not $SCENARIO" >&2; exit 2; }
fi
case $SCENARIO in
  stack | refresh-cancel | delete-during-sync)
    [ -f "$FIXTURE/web/dist/index.html" ] \
      || { echo "$FIXTURE/web/dist is missing; run corepack pnpm --dir $FIXTURE/web build" >&2; exit 2; }
    ;;
esac

APP=$(basename "$FIXTURE")
PROJECT=${TRACE_E2E_PROJECT:-trace-e2e-$APP}
BAUKIT_BIN=${BAUKIT_BIN:-$(cli_bin)}
TRACES=$OUT/traces
OVERRIDE=$OUT/compose.override.yaml
export BAUKIT_TRACE_USER BAUKIT_TRACE_HOST_DIR=$TRACES COMPOSE_PROJECT_NAME=$PROJECT
BAUKIT_TRACE_USER="$(id -u):$(id -g)"
[ "$SCENARIO" = f05 ] && export BAUKIT_TRACE_WORKER_2_ID=w1

compose() { docker compose -f "$FIXTURE/compose.yaml" -f "$OVERRIDE" --profile trace "$@"; }

# The host ports come from the generated product, so one generated with --port-offset runs beside
# one with the default ports.
ports=$(python3 "$REPO/scripts/fixture_ports.py" "$FIXTURE")
read -r API_PORT _ KEYCLOAK_PORT <<<"$ports"
API_URL=http://localhost:$API_PORT
KEYCLOAK_URL=http://localhost:$KEYCLOAK_PORT
sql() { compose exec -T postgres psql -U postgres -d "$(suite_db)" -tAc "$1"; }

cleanup() {
  compose --profile peer down -v --remove-orphans --rmi local >/dev/null 2>&1 || true
  bash "$REPO/scripts/reap-test-containers.sh" >/dev/null 2>&1 || true
}

# The API reaches Keycloak through scripts/idp_delay_proxy.py, which holds Keycloak's answer to the first
# refresh grant past the request timeout. The timeout drops the refresh after Keycloak rotated. The
# statement timeout must stay below the request timeout.
refresh_cancel_api() {
  local prefix
  prefix=$(printf '%s' "$APP" | tr 'a-z-' 'A-Z_')
  printf '    environment:\n'
  printf '      %s__HTTP__REQUEST_TIMEOUT: "%s"\n' "$prefix" "$REFRESH_CANCEL_REQUEST_TIMEOUT"
  printf '      %s__DATABASE__STATEMENT_TIMEOUT: "%s"\n' "$prefix" "$REFRESH_CANCEL_STATEMENT_TIMEOUT"
  printf '      %s__AUTH__BROWSER_SESSION__INTERNAL_ISSUER: http://trace-idp-delay:8080/realms/%s\n' "$prefix" "$APP"
  printf '    depends_on:\n      trace-idp-delay:\n        condition: service_started\n'
}

# The API deletes identities through the proxy, which answers every user deletion with a bare 404:
# the answer F-40's deleter took for success. The Keycloak deleter accepts plain HTTP only on
# loopback, so the proxy shares trace-net's network namespace with the API and listens on
# localhost:$ADMIN_PROXY_PORT.
delete_during_sync_api() {
  local prefix
  prefix=$(printf '%s' "$APP" | tr 'a-z-' 'A-Z_')
  printf '    environment:\n'
  printf '      %s__AUTH__IDENTITY_ADMIN_BASE_URL: http://localhost:%s\n' "$prefix" "$ADMIN_PROXY_PORT"
  # Both devices pull one row a page and the phone creates in a loop, past the default identity and
  # IP limits; a run where the erase holds the subject lock for seconds sends hundreds of requests.
  local scope
  for scope in IDENTITY IP; do
    printf '      %s__RATE_LIMIT__%s__REQUESTS_PER_PERIOD: "6000"\n      %s__RATE_LIMIT__%s__BURST: "500"\n' \
      "$prefix" "$scope" "$prefix" "$scope"
  done
  printf '    depends_on:\n      trace-idp-delay:\n        condition: service_started\n'
}

# $1 is the proxy's extra arguments, as YAML list items.
idp_proxy() {
  printf '  trace-idp-delay:\n    profiles: [trace]\n    image: %s\n' "$PROXY_IMAGE"
  printf '    user: "65532:65532"\n    volumes:\n      - %s/scripts/idp_delay_proxy.py:/proxy.py:ro\n' "$REPO"
  printf '    command: [python3, /proxy.py, --upstream, "http://keycloak:8080", %s]\n' "$1"
  printf '    depends_on:\n      keycloak:\n        condition: service_healthy\n'
  [ -z "${2:-}" ] || printf '%s\n' "$2"
}

refresh_cancel_proxy() { idp_proxy "--hold, \"$REFRESH_CANCEL_IDP_HOLD\", --hold-count, \"1\""; }
delete_during_sync_proxy() {
  idp_proxy "--listen, \"127.0.0.1:$ADMIN_PROXY_PORT\", --hold, \"0\", --hold-count, \"0\", --bare-not-found-deletes" \
    "$(printf '      trace-net:\n        condition: service_started\n    network_mode: service:trace-net\n')"
}

# The traced build services the fixture's compose file defines: migrate, api and any workers.
traced_services() {
  grep -oE '^  trace-(migrate|api|worker-[0-9]+):' "$FIXTURE/compose.yaml" | tr -d ' :'
}

started_services() { traced_services | grep -v '^trace-migrate$'; }
workers() { traced_services | grep -c '^trace-worker-' || true; }
has_auth() { grep -q '^  keycloak:' "$FIXTURE/compose.yaml"; }

# A revert builds from its own paths, backend-REVERT and rust-REVERT, so cargo gives its baukit crates their
# own package ids. Every variant can then share one target cache and compile only baukit again. With equal
# paths cargo would judge freshness by mtime and reuse the crates of the variant built before.
prepare_variant() {
  local fixture=$1
  RUST_DESTINATION=$REPO/rust
  BACKEND_CONTEXT=backend
  [ -n "$REVERT" ] || return 0
  RUST_DESTINATION=$REPO/rust-$REVERT
  BACKEND_CONTEXT=backend-$REVERT
  rsync -a --delete --exclude target "$fixture/backend/" "$fixture/$BACKEND_CONTEXT/"
  find "$fixture/$BACKEND_CONTEXT" -name Cargo.toml -exec sed -i "s#$REPO/rust/#$RUST_DESTINATION/#g" {} +
  grep -rqF --include=Cargo.toml "$RUST_DESTINATION/" "$fixture/$BACKEND_CONTEXT" \
    || { echo "no manifest of $fixture points at $REPO/rust" >&2; exit 2; }
}

prepare() {
  rm -rf "$TRACES"
  mkdir -p "$TRACES"
  copy_baukit_rust "$FIXTURE"
  [ -z "$REVERT" ] || apply_revert "$REVERT" "$FIXTURE/baukit-rust"
  if [ "$SCENARIO" = suite-link ]; then
    [ -d "$FIXTURE-peer" ] || { echo "$FIXTURE-peer is missing; run suite-link-fixture" >&2; exit 2; }
    rsync -a --delete "$FIXTURE/baukit-rust/" "$FIXTURE-peer/baukit-rust/"
    prepare_variant "$FIXTURE-peer"
  fi
  prepare_variant "$FIXTURE"
  {
    echo "services:"
    for service in $(traced_services); do
      printf '  %s:\n    build:\n      args:\n        BAUKIT_CONTEXT: baukit-rust\n        BAUKIT_DESTINATION: %s\n' \
        "$service" "$RUST_DESTINATION"
      printf '        BACKEND_CONTEXT: %s\n        CARGO_TARGET_CACHE_PREFIX: %s\n' "$BACKEND_CONTEXT" "$PROJECT"
      [ -z "${CARGO_BUILD_JOBS:-}" ] || printf '        CARGO_BUILD_JOBS: "%s"\n' "$CARGO_BUILD_JOBS"
      [ "$service" != trace-api ] || [ "$SCENARIO" != refresh-cancel ] || refresh_cancel_api
      [ "$service" != trace-api ] || [ "$SCENARIO" != suite-peer-leaves ] || suite_peer_leaves_api
      [ "$service" != trace-api ] || [ "$SCENARIO" != membership-cache ] || membership_cache_api
      [ "$service" != trace-api ] || [ ! -d "$FIXTURE-peer" ] || suite_link_api
      [ "$service" != trace-api ] || [ "$SCENARIO" != delete-during-sync ] || delete_during_sync_api
    done
    printf '  postgres:\n    ports: !override\n      - 127.0.0.1::5432\n'
    [ "$SCENARIO" != refresh-cancel ] || refresh_cancel_proxy
    [ "$SCENARIO" != delete-during-sync ] || delete_during_sync_proxy
    [ "$SCENARIO" != membership-cache ] || membership_hub_service
    [ "$SCENARIO" != suite-link ] || suite_peer_services
  } >"$OVERRIDE"
  [ "$SCENARIO" != membership-cache ] || build_stand_in membership_hub_stand_in || exit 2
  compose build >"$OUT/build.log" 2>&1 || { tail -40 "$OUT/build.log" >&2; exit 2; }
  if [ "$SCENARIO" = suite-link ]; then
    compose --profile peer build peer-migrate peer-api >>"$OUT/build.log" 2>&1 || { tail -40 "$OUT/build.log" >&2; exit 2; }
  fi
  local started=()
  mapfile -t started < <(started_services)
  compose up -d --wait "${started[@]}" >"$OUT/up.log" 2>&1 \
    || { tail -20 "$OUT/up.log" >&2; compose logs --no-color trace-api >"$OUT/api.log" 2>&1; tail -20 "$OUT/api.log" >&2; exit 2; }
}

enqueue() {
  suite_sql "INSERT INTO job_outbox (id, job_type, payload, max_attempts)
       SELECT gen_random_uuid(), 'item.created', jsonb_build_object('item_id', gen_random_uuid()), 3
       FROM generate_series(1, $1)" >/dev/null
}

drain() {
  local open
  for _ in $(seq 1 "$DRAIN_SECONDS"); do
    open=$(sql "SELECT count(*) FROM job_outbox WHERE job_type = 'item.created' AND status IN ('pending', 'running')")
    [ "$open" = 0 ] && return 0
    sleep 1
  done
  echo "jobs still open after ${DRAIN_SECONDS}s" >&2
  return 1
}

wait_for_running() {
  for _ in $(seq 1 100); do
    [ "$(sql "SELECT count(*) FROM job_outbox WHERE status = 'running' $1")" -gt 0 ] && return 0
  done
  return 1
}

# The browser runs in its own network namespace: other lanes and gates create Docker networks, and Chromium
# aborts its requests with ERR_NETWORK_CHANGED when one appears on its host.
playwright() {
  (cd "$FIXTURE/web" && E2E_TRACE_DIR=$TRACES BAUKIT_MODELS_DIR=$REPO/models BAUKIT_BIN=$BAUKIT_BIN \
    E2E_TRACE_COMPOSE_FILE=$FIXTURE/compose.yaml CI=true \
    python3 "$REPO/scripts/loopback_relay.py" --port "$API_PORT" --port "$KEYCLOAK_PORT" -- \
    corepack pnpm exec playwright test --config "$@")
}

# Retries a condition for up to WAIT_SECONDS; $1 names it in the error.
wait_until() {
  local what=$1 deadline=$((SECONDS + WAIT_SECONDS))
  shift
  until "$@"; do
    [ "$SECONDS" -lt "$deadline" ] || { echo "timed out waiting: $what" >&2; return 1; }
    sleep 0.2
  done
}

sql_is() { [ "$(sql "$1" 2>/dev/null)" = "$2" ]; }

scenario_two_workers() {
  local claimed
  enqueue 300 || return 1
  drain || return 1
  claimed=$(sql "SELECT string_agg(DISTINCT line::jsonb->'args'->>'worker', ' ') FROM baukit_trace_events
                 WHERE line::jsonb->>'model' = 'JobLease' AND line::jsonb->>'event' = 'Claim'")
  echo "workers that claimed a job: $claimed"
  [ "$claimed" = "w1 w2" ] || { echo "only one worker claimed jobs" >&2; return 1; }
}

W1_LEASES="FROM job_outbox WHERE job_type = 'item.created' AND status = 'running' AND locked_by = 'w1'"

# Freezes w1 while it holds a lease. A statement it sent before the freeze still commits, so the lease
# counts only once PostgreSQL has no statement running.
freeze_w1_with_a_lease() {
  local held
  for _ in $(seq 1 "$KILL_ATTEMPTS"); do
    wait_for_running "AND job_type = 'item.created' AND locked_by = 'w1'" || return 1
    compose pause trace-worker-1 >/dev/null 2>&1 || return 1
    sleep 0.3
    held=$(sql "SELECT count(*) $W1_LEASES")
    [ "$held" = 0 ] || return 0
    compose unpause trace-worker-1 >/dev/null 2>&1 || return 1
  done
  return 1
}

scenario_worker_kill() {
  local held reclaimed
  enqueue 3000 || return 1
  freeze_w1_with_a_lease || { echo "w1 never held a lease to be killed with" >&2; return 1; }
  compose kill trace-worker-1 >/dev/null || return 1
  held=$(sql "SELECT string_agg(quote_literal(id), ',') $W1_LEASES")
  echo "leases held by the killed w1: ${held:-none}"
  [ -n "$held" ] || { echo "the kill hit no lease" >&2; return 1; }
  drain || return 1
  reclaimed=$(sql "SELECT count(*) FROM job_outbox WHERE id IN ($held) AND (status <> 'succeeded' OR attempts < 2)")
  [ "$reclaimed" = 0 ] || { echo "$reclaimed killed leases were not reclaimed and finished" >&2; return 1; }
}

api_ready() {
  for _ in $(seq 1 60); do
    compose exec -T trace-api /app/api --probe-readiness >/dev/null 2>&1 && return 0
    sleep 1
  done
  echo "the API was not ready again within 60s" >&2
  return 1
}

# A device pulls before and after the restart, one request at a time, so SyncPull spans it too.
scenario_pg_restart() {
  local first started open
  rm -f "$OUT"/tablet.*
  SYNC_TOKEN=$(sync_token) || return 1
  first=$(sync_write POST /items '{"name":"before restart"}') || return 1
  sync_write POST /items '{"name":"second before restart"}' >/dev/null || return 1
  sync_pull tablet >/dev/null || return 1
  enqueue 2000 || return 1
  wait_for_running "AND job_type = 'item.created'" || { echo "no job ran before the restart" >&2; return 1; }
  started=$(sql "SELECT pg_postmaster_start_time()") || return 1
  compose restart postgres >/dev/null || return 1
  wait_until "PostgreSQL answers again" sql_is "SELECT 1" 1 || return 1
  sql_is "SELECT pg_postmaster_start_time() > '$started'" t || { echo "PostgreSQL did not restart" >&2; return 1; }
  open=$(sql "SELECT count(*) FROM job_outbox WHERE job_type = 'item.created' AND status IN ('pending', 'running')")
  echo "jobs open after the restart: $open"
  [ "$open" -gt 0 ] || { echo "the workers were done before the restart" >&2; return 1; }
  drain || return 1
  api_ready || return 1
  sync_write PUT "/items/$first" '{"name":"renamed after restart"}' >/dev/null || return 1
  sync_catch_up tablet || return 1
  echo "tablet applied $(wc -l <"$OUT/tablet.changes") changes"
}

purge_is() { [ "$(purge_state "$1")" = "$2" ]; }

# Whether process 1 let go of a lost attempt. The runner drops the handler and warns, and an attempt that
# still completes leaves a Complete line: in the database when it changed the row, else in $TRACES.
lost_attempt_ended() {
  compose logs --no-color trace-worker-1 2>/dev/null | grep -F "worker lost the job lease" | grep -F "$1" >/dev/null \
    && return 0
  { command cat "$TRACES"/*.ndjson 2>/dev/null; sql "SELECT line FROM baukit_trace_events WHERE line LIKE '%\"Complete\"%'"; } \
    | grep '"event":"Complete"' | grep -F "\"job\":\"$1\"" | grep "\"attempt\":1[,}]" >/dev/null
}

purge_state() { sql "SELECT status || ' attempt ' || attempts FROM job_outbox WHERE id = '$1'"; }

# Both processes run as w1, so in JobLease.tla they are two slots of one worker. Process 1 holds a
# slow retention purge past its lease, process 2 reclaims it as attempt 2, then process 1 resumes
# with its lost attempt.
scenario_f05() {
  local job
  sql "INSERT INTO baukit_auth_browser_sessions (id, secret_hash, family_id, subject, revoked_at,
         created_at, last_used_at, idle_expires_at, absolute_expires_at)
       SELECT gen_random_uuid(), decode(repeat('00', 32), 'hex'), gen_random_uuid(), 's', now() - interval '9 days',
         now() - interval '10 days', now() - interval '10 days', now() - interval '9 days', now() - interval '9 days'
       FROM generate_series(1, 300000)" >/dev/null
  compose pause trace-worker-2 >/dev/null || return 1
  job=$(sql "INSERT INTO job_outbox (id, job_type, payload, max_attempts)
             SELECT gen_random_uuid(), job_type, payload, 3 FROM job_outbox WHERE job_type = 'retention.purge' LIMIT 1
             RETURNING id" | head -1)
  [ -n "$job" ] || { echo "no retention.purge job to copy" >&2; return 1; }
  wait_until "process 1 claims the purge" purge_is "$job" "running attempt 1" || return 1
  sleep 3
  compose pause trace-worker-1 >/dev/null || return 1
  purge_is "$job" "running attempt 1" || { echo "the purge ended before process 1 was paused" >&2; return 1; }
  compose unpause trace-worker-2 >/dev/null || return 1
  wait_until "process 2 reclaims the purge" purge_is "$job" "running attempt 2" || return 1
  compose pause trace-worker-2 >/dev/null || return 1
  purge_is "$job" "running attempt 2" || { echo "process 2 ended the purge before process 1 resumed" >&2; return 1; }
  ! lost_attempt_ended "$job" || { echo "process 1 was done before it lost the lease" >&2; return 1; }
  compose unpause trace-worker-1 >/dev/null || return 1
  wait_until "process 1 ends its lost attempt" lost_attempt_ended "$job" || return 1
  compose unpause trace-worker-2 >/dev/null || return 1
  wait_until "the purge ends" purge_is "$job" "succeeded attempt 2" || return 1
  echo "purge job $job: $(purge_state "$job")"
  compose stop trace-worker-1 trace-worker-2 >/dev/null
}

# An access token for the `test` user of product $1's realm (default: the fixture's) through the web
# client, from the product's own headless PKCE helper. The API accepts only tokens whose `azp` is a
# listed client.
sync_token() {
  local app=${1:-$APP}
  python3 - "$FIXTURE/scripts/pkce-login.py" "$KEYCLOAK_URL/realms/$app" "$app-web" <<'PY'
import http.cookiejar, importlib.util, sys, urllib.request
spec = importlib.util.spec_from_file_location("pkce_login", sys.argv[1])
helper = importlib.util.module_from_spec(spec)
sys.modules["pkce_login"] = helper
spec.loader.exec_module(helper)
redirect = "http://localhost:5173/"
client = urllib.request.build_opener(
    urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar(policy=helper.LocalDevelopmentCookiePolicy())),
    helper.CallbackRedirectHandler(redirect),
)
request = helper.LoginRequest(username="test", password="development-password", client_id=sys.argv[3],
                              redirect_uri=redirect, scope="openid profile email")
print(helper.login(client, helper.discover(client, sys.argv[2]), request))
PY
}

# Without auth the product owns every item as one anonymous owner, so SYNC_TOKEN stays empty.
sync_call() {
  curl -fsS -X "$1" ${SYNC_TOKEN:+-H "authorization: Bearer $SYNC_TOKEN"} -H 'content-type: application/json' \
    ${3:+--data "$3"} "$API_URL$2"
}

sync_write() { sync_call "$1" "$2" "${3:-}" | python3 -c 'import json, sys; print(json.load(sys.stdin)["id"])'; }

# Pulls one page for a device and stores its cursor in $OUT/<device>.cursor as
# "revision id horizon"; prints the page's `more`.
sync_pull() {
  local cursor=$OUT/$1.cursor revision=0 id='' horizon='' query
  [ ! -s "$cursor" ] || read -r revision id horizon <"$cursor"
  query="afterRevision=$revision&limit=$SYNC_PAGE${id:+&afterId=$id}${horizon:+&horizonRevision=$horizon}"
  sync_call GET "/sync/items?$query" | python3 -c '
import json, sys
page = json.load(sys.stdin)
with open(sys.argv[1], "w") as out:
    out.write("%s %s %s\n" % (page["nextRevision"], page["nextId"], page.get("horizonRevision") or ""))
with open(sys.argv[2], "a") as log:
    for change in page["changes"]:
        log.write("%s %s %s\n" % (change["id"], change["revision"], change["deleted"]))
print(str(page["more"]).lower())' "$cursor" "$OUT/$1.changes"
}

sync_catch_up() {
  for _ in $(seq 1 50); do [ "$(sync_pull "$1")" = false ] && return 0; done
  echo "device $1 did not catch up" >&2
  return 1
}

# One device pulls page by page while its owner creates, renames and deletes items. The two-device
# case runs in delete-during-sync, where each device sends its own deviceId.
scenario_sync() {
  local first second third
  rm -f "$OUT"/phone.*
  SYNC_TOKEN=$(sync_token) || return 1
  first=$(sync_write POST /items '{"name":"first"}') || return 1
  second=$(sync_write POST /items '{"name":"second"}') || return 1
  sync_pull phone >/dev/null || return 1
  third=$(sync_write POST /items '{"name":"third"}') || return 1
  sync_pull phone >/dev/null || return 1
  sync_write PUT "/items/$first" '{"name":"first renamed"}' >/dev/null || return 1
  sync_call DELETE "/items/$second" >/dev/null || return 1
  sync_pull phone >/dev/null || return 1
  sync_call DELETE "/items/$third" >/dev/null || return 1
  sync_catch_up phone || return 1
  echo "phone applied $(wc -l <"$OUT/phone.changes") changes"
}

# fixture-gate: the generated-fixture gate's trace run. One device pulls while the owner creates,
# renames and deletes items. Each create queues an item.created job, so a fixture with workers
# also writes JobLease lines; the scenario waits until the workers drained them.
scenario_fixture_gate() {
  local first second
  rm -f "$OUT"/gate.*
  SYNC_TOKEN=
  if has_auth; then SYNC_TOKEN=$(sync_token) || return 1; fi
  first=$(sync_write POST /items '{"name":"gate first"}') || return 1
  second=$(sync_write POST /items '{"name":"gate second"}') || return 1
  sync_pull gate >/dev/null || return 1
  sync_write POST /items '{"name":"gate third"}' >/dev/null || return 1
  sync_write PUT "/items/$first" '{"name":"gate first renamed"}' >/dev/null || return 1
  sync_call DELETE "/items/$second" >/dev/null || return 1
  sync_catch_up gate || return 1
  echo "gate device applied $(wc -l <"$OUT/gate.changes") changes"
  [ "$(workers)" = 0 ] || drain
}

# The models a scenario must leave an accepted trace for.
needed_models() {
  case $SCENARIO in
    stack) echo "JobLease BffSessionFamily SyncPull" ;;
    refresh-cancel) echo BffSessionFamily ;;
    two-workers | worker-kill | f05) echo JobLease ;;
    sync) echo SyncPull ;;
    pg-restart) echo "JobLease SyncPull" ;;
    delete-during-sync) echo "ErasureSaga SyncPull JobLease" ;;
    suite-peer-leaves) echo SuiteInbox ;;
    membership-cache) echo "MembershipCache SuiteInbox" ;;
    suite-link) echo SuiteLink ;;
    fixture-gate) if [ "$(workers)" = 0 ]; then echo SyncPull; else echo "SyncPull JobLease"; fi ;;
  esac
}

# suite-peer-leaves: the API runs in hub mode. The hub settings point at an unused local port; the
# scenario's events never reach the hub, they only arrive from it.
SUITE_HUB_SECRET=suite-peer-leaves-receiver-secret-0123456789
SUITE_HUB_SOURCE=identity_hub
SUITE_HUB_EVENTS=6
SUITE_HUB_DEADLINE_SECONDS=300
SUITE_HUB_KILL_AFTER=2
SUITE_HUB_PACE_MILLIS=1500
SUITE_RECEIPT_AGE_DAYS=31

suite_peer_leaves_api() {
  local prefix
  prefix=$(printf '%s' "$APP" | tr 'a-z-' 'A-Z_')
  printf '    environment:\n'
  printf '      %s__PLATFORM__PRODUCT_ID: %s\n' "$prefix" "$(suite_db)"
  printf '      %s__PLATFORM__HUB_ISSUER: http://localhost:9\n' "$prefix"
  printf '      %s__PLATFORM__JWKS_URL: http://localhost:9/keys.json\n' "$prefix"
  printf '      %s__PLATFORM__SOURCE_APP: %s\n' "$prefix" "$SUITE_HUB_SOURCE"
  printf '      %s__PLATFORM__EVENT_TYPE_PREFIX: %s\n' "$prefix" "$SUITE_HUB_SOURCE"
  printf '      %s__PLATFORM__RECEIVER_SECRET: %s\n' "$prefix" "$SUITE_HUB_SECRET"
  printf '      %s__PLATFORM_HUB__TICKET_URL: http://localhost:9/platform/v1/entitlements/tickets\n' "$prefix"
  printf '      %s__PLATFORM_HUB__SERVICE_TOKEN: suite-peer-leaves-service-token\n' "$prefix"
  printf '      %s__PLATFORM_HUB__ALLOW_LOCAL_HTTP: "true"\n' "$prefix"
}

suite_db() { printf '%s' "$APP" | tr '-' '_'; }
suite_sql() { compose exec -T postgres psql -U postgres -d "$(suite_db)" -tAc "$1"; }
suite_receipts() { suite_sql "SELECT count(*) FROM platform_inbound_receipts"; }

build_stand_in() {
  RUSTC_WRAPPER=${RUSTC_WRAPPER-$(command -v sccache || true)} cargo build --manifest-path "$REPO/rust/Cargo.toml" -p baukit-suite \
    --example "$1" --features hub-stand-in,postgres,trace-validation >"$OUT/hub-build.log" 2>&1 \
    || { tail -20 "$OUT/hub-build.log" >&2; return 1; }
}

# The hub stand-in (baukit-suite example suite_hub_stand_in) delivers revisioned events. After it saw
# SUITE_HUB_KILL_AFTER acknowledgements the API is killed and started again; the hub retries every
# event until it has a receipt. Then the receipts are backdated past the 30-day retention and the
# worker's retention purge deletes them.
scenario_suite_peer_leaves() {
  local port hub_log=$OUT/hub.log hub
  port=$(compose port postgres 5432 | sed 's/.*://')
  build_stand_in suite_hub_stand_in || return 1
  HUB_INBOUND_URL=$API_URL/platform/inbound HUB_RECEIVER_SECRET=$SUITE_HUB_SECRET \
    HUB_DATABASE_URL="postgres://postgres:postgres@localhost:$port/$(suite_db)" HUB_SOURCE_APP=$SUITE_HUB_SOURCE \
    HUB_EVENTS=$SUITE_HUB_EVENTS HUB_PACE_MILLIS=$SUITE_HUB_PACE_MILLIS HUB_DEADLINE_SECONDS=$SUITE_HUB_DEADLINE_SECONDS BAUKIT_TRACE_DIR=$TRACES \
    "$REPO/rust/target/debug/examples/suite_hub_stand_in" >"$hub_log" 2>"$OUT/hub.err" &
  hub=$!
  touch "$hub_log"
  until grep -q "^acked $SUITE_HUB_KILL_AFTER\$" "$hub_log"; do
    kill -0 "$hub" 2>/dev/null || { tail -5 "$OUT/hub.err" >&2; return 1; }
    sleep 0.2
  done
  compose kill trace-api >/dev/null
  sleep 3
  compose up -d --wait trace-api >/dev/null
  wait "$hub" || { tail -5 "$OUT/hub.err" >&2; return 1; }
  echo "hub: $(grep -c '^acked' "$hub_log") events acked, $(grep -c failed "$OUT/hub.err") failed attempts"
  grep -q failed "$OUT/hub.err" || { echo "no delivery failed while the API was gone" >&2; return 1; }
  suite_sql "UPDATE platform_inbound_receipts SET received_at = now() - interval '$SUITE_RECEIPT_AGE_DAYS days'" >/dev/null
  suite_sql "INSERT INTO job_outbox (id, job_type, payload, max_attempts)
       SELECT gen_random_uuid(), job_type, payload, 3 FROM job_outbox WHERE job_type = 'retention.purge' LIMIT 1" \
    >/dev/null
  for _ in $(seq 1 "$DRAIN_SECONDS"); do [ "$(suite_receipts)" = 0 ] && break; sleep 1; done
  echo "receipts left after purge: $(suite_receipts)"
  [ "$(suite_receipts)" = 0 ]
}

# membership-cache: the hub stand-in (baukit-suite example membership_hub_stand_in) runs in trace-net's
# network namespace, because the API reaches plain HTTP only on loopback. The stand-in plays the
# member too, with a token for the realm's test user.
MEMBERSHIP_HUB_PORT=8097
MEMBERSHIP_HUB_IMAGE=gcr.io/distroless/cc-debian13:nonroot@sha256:cb87acc574abe719b6e5c547384defa2f7b1f24af9605d3f618cf852495d8be2

membership_cache_api() {
  local prefix
  prefix=$(printf '%s' "$APP" | tr 'a-z-' 'A-Z_')
  suite_peer_leaves_api
  printf '      %s__PLATFORM_HUB__API_URL: http://localhost:%s\n' "$prefix" "$MEMBERSHIP_HUB_PORT"
  printf '      %s__PLATFORM_HUB__IDENTITY_DOMAIN: suite-test\n' "$prefix"
}

membership_hub_service() {
  printf '  trace-hub:\n    profiles: [trace-hub]\n    image: %s\n    user: "%s"\n' "$MEMBERSHIP_HUB_IMAGE" "$BAUKIT_TRACE_USER"
  printf '    network_mode: service:trace-net\n    entrypoint: [/hub]\n    environment:\n'
  printf '      HUB_LISTEN: 127.0.0.1:%s\n      HUB_API_URL: %s\n' "$MEMBERSHIP_HUB_PORT" "$API_URL"
  printf '      HUB_RECEIVER_SECRET: %s\n      HUB_SOURCE_APP: %s\n' "$SUITE_HUB_SECRET" "$SUITE_HUB_SOURCE"
  printf '      HUB_DATABASE_URL: postgres://postgres:postgres@postgres:5432/%s\n' "$(suite_db)"
  printf '      HUB_USER_TOKEN:\n      BAUKIT_TRACE_DIR: /traces\n    volumes:\n'
  printf '      - %s/rust/target/debug/examples/membership_hub_stand_in:/hub:ro\n      - %s:/traces\n' "$REPO" "$TRACES"
}

scenario_membership_cache() {
  local token
  token=$(sync_token) || return 1
  HUB_USER_TOKEN=$token compose run --rm --no-deps -T trace-hub
}

# suite-link: $FIXTURE is alpha and links with beta, the product in $FIXTURE-peer. Beta runs in the same
# Compose project with its own database and Keycloak realm, and shares trace-net's loopback with
# alpha because the suite accepts plain HTTP only there.
SUITE_PEER_PORT=8098
SUITE_PEER_OPS_PORT=9098
SUITE_PEER_URL=http://localhost:$SUITE_PEER_PORT
# Base64 of 32 zero bytes. The scenario's link secrets live as long as its containers.
SUITE_ROOT_KEY="$(printf 'A%.0s' $(seq 43))="
SUITE_BARRIER_POLLS=40
SUITE_CODES_LOCK="relation = 'suite_link_codes'::regclass"

suite_link_settings() {
  local app_id=$1 own=$2 other=$3 other_url=$4
  printf '      SUITE_LINK_SETTINGS: >-\n        {"app_id": "%s", "root_key": "%s", "suite": {"allow_loopback": true,\n' \
    "$app_id" "$SUITE_ROOT_KEY"
  printf '        "public_api_url": "%s", "public_web_url": "%s",\n' "$own" "$own"
  printf '        "peers": {"%s": {"api_url": "%s", "web_url": "%s"}}}}\n' "$other" "$other_url" "$other_url"
}

# The API of a linked product does not start without its peer's settings, whatever the scenario.
suite_link_api() {
  printf '    environment:\n'
  suite_link_settings alpha "$API_URL" beta "$SUITE_PEER_URL"
}

suite_peer_build() {
  printf '    build:\n      context: %s\n      dockerfile: backend/Dockerfile\n      target: %s\n      args:\n' "$FIXTURE-peer" "$1"
  printf '        BACKEND_CONTEXT: %s\n        LIMITS_FILE: limits.json\n        BAUKIT_TRACE_VALIDATION: "1"\n' "$BACKEND_CONTEXT"
  printf '        BAUKIT_CONTEXT: baukit-rust\n        BAUKIT_DESTINATION: %s\n' "$RUST_DESTINATION"
  printf '        CARGO_TARGET_CACHE_PREFIX: %s-peer\n' "$PROJECT"
  [ -z "${CARGO_BUILD_JOBS:-}" ] || printf '        CARGO_BUILD_JOBS: "%s"\n' "$CARGO_BUILD_JOBS"
}

suite_peer_services() {
  local prefix database
  prefix=$(printf '%s' "$APP-peer" | tr 'a-z-' 'A-Z_')
  database="postgres://app:app@postgres:5432/$(suite_db)_peer"
  printf '  keycloak:\n    volumes:\n      - %s/keycloak/realm.json:/opt/keycloak/data/import/%s-realm.json:ro\n' \
    "$FIXTURE-peer" "$APP-peer"
  printf '  trace-net:\n    ports:\n      - 127.0.0.1:%s:%s\n' "$SUITE_PEER_PORT" "$SUITE_PEER_PORT"
  printf '  peer-migrate:\n    profiles: [peer]\n'
  suite_peer_build migrate
  printf '    environment:\n      %s__DATABASE__URL: %s\n' "$prefix" "$database"
  printf '  peer-api:\n    profiles: [peer]\n    network_mode: service:trace-net\n    user: "%s"\n' "$BAUKIT_TRACE_USER"
  suite_peer_build api
  printf '    volumes:\n      - %s:/traces\n      - %s/config:/app/config:ro\n' "$TRACES" "$FIXTURE-peer"
  printf '    healthcheck:\n      test: [CMD, /app/api, --probe-readiness]\n      interval: 2s\n      timeout: 3s\n      retries: 60\n'
  printf '    environment:\n      HOSTNAME: peer-api\n      BAUKIT_TRACE_DIR: /traces\n'
  printf '      %s__DATABASE__URL: %s\n      %s__RATE_LIMIT__REDIS_URL: redis://redis:6379/1\n' "$prefix" "$database" "$prefix"
  printf '      %s__HTTP__BIND_ADDRESS: 0.0.0.0\n      %s__HTTP__PORT: "%s"\n' "$prefix" "$prefix" "$SUITE_PEER_PORT"
  printf '      %s__OPS__PORT: "%s"\n' "$prefix" "$SUITE_PEER_OPS_PORT"
  suite_link_settings beta "$SUITE_PEER_URL" alpha "$API_URL"
}

suite_peer_sql() { compose exec -T postgres psql -U postgres -d "$(suite_db)_peer" -qtAc "$1"; }

# Holds beta's code table until both completes wait there, so both prepared their exchange before
# beta answers either. Gives up after SUITE_BARRIER_POLLS polls, below the 5 s lock timeout.
suite_link_barrier() {
  suite_peer_sql "BEGIN; LOCK TABLE suite_link_codes IN ACCESS EXCLUSIVE MODE;
    DO \$\$ DECLARE waiting int; BEGIN
      FOR _ IN 1..$SUITE_BARRIER_POLLS LOOP
        SELECT count(*) INTO waiting FROM pg_locks WHERE $SUITE_CODES_LOCK AND NOT granted;
        EXIT WHEN waiting = 2;
        PERFORM pg_sleep(0.1);
      END LOOP;
      RAISE WARNING 'completes held at the barrier: %', waiting;
    END \$\$; COMMIT;" >"$OUT/barrier.log" 2>&1
}

scenario_suite_link() {
  local barrier status=0
  compose exec -T postgres psql -U postgres -qc "CREATE DATABASE $(suite_db)_peer OWNER app" || return 1
  compose run --rm --no-deps -T peer-migrate || return 1
  compose up -d --no-deps --wait peer-api || { compose logs --no-color peer-api | tail -20 >&2; return 1; }
  ALPHA_TOKEN=$(sync_token) || return 1
  BETA_TOKEN=$(sync_token "$APP-peer") || return 1
  export ALPHA_TOKEN BETA_TOKEN ALPHA_URL=$API_URL BETA_URL=$SUITE_PEER_URL
  python3 "$REPO/scripts/suite_link_e2e.py" authorize "$OUT/link.json" || return 1
  suite_link_barrier &
  barrier=$!
  for _ in $(seq 1 "$SUITE_BARRIER_POLLS"); do
    [ "$(suite_peer_sql "SELECT count(*) FROM pg_locks WHERE $SUITE_CODES_LOCK AND granted AND mode = 'AccessExclusiveLock'")" = 1 ] && break
  done
  python3 "$REPO/scripts/suite_link_e2e.py" complete "$OUT/link.json" || status=$?
  wait "$barrier"
  grep -q 'barrier: 2' "$OUT/barrier.log" || { cat "$OUT/barrier.log" >&2; return 1; }
  return "$status"
}

# delete-during-sync holds the erase at a barrier between its EraseLock line and its product delete:
# a statement trigger on `items` DELETE waits for an advisory lock this script holds. The spec keeps
# creating items while the erase runs. The script lets the erase go once a create met it there:
# either the create waits for the subject lock the erase holds (the fixed design), or it passed the
# guard after the erase locked (F-42). Such a create then waits on the erase's counter row lock with
# its RequestGuarded line uncommitted, so the script looks for that wait as well as for a committed
# line. The erase must be released before its lock_timeout cancels it.
ERASE_BARRIER_KEY=7311
ERASE_BARRIER_POLLS=600
BARRIER_LOCK="locktype = 'advisory' AND classid = 0 AND objid = $ERASE_BARRIER_KEY AND objsubid = 1"

erase_barrier_hold() {
  sql "CREATE FUNCTION trace_e2e_erase_barrier() RETURNS trigger LANGUAGE plpgsql AS \$\$
       BEGIN PERFORM pg_advisory_xact_lock_shared($ERASE_BARRIER_KEY); RETURN NULL; END \$\$;
       CREATE TRIGGER trace_e2e_erase_barrier BEFORE DELETE ON items
       FOR EACH STATEMENT EXECUTE FUNCTION trace_e2e_erase_barrier()" >/dev/null
  rm -f "$OUT/barrier.fifo"
  mkfifo "$OUT/barrier.fifo"
  compose exec -T postgres psql -U postgres -d "$(suite_db)" -q <"$OUT/barrier.fifo" >"$OUT/barrier.log" 2>&1 &
  exec 7>"$OUT/barrier.fifo"
  echo "SELECT pg_advisory_lock($ERASE_BARRIER_KEY);" >&7
  wait_until "the script holds the erase barrier" sql_is "SELECT count(*) FROM pg_locks WHERE $BARRIER_LOCK AND granted" 1
}

barrier_polls() {
  local polls=0
  until [ "$(sql "$1")" -gt 0 ]; do
    polls=$((polls + 1))
    [ "$polls" -lt "$ERASE_BARRIER_POLLS" ] || return 1
    sleep 0.2
  done
}

# Counts creates that passed the guard after trace sequence $1: committed RequestGuarded lines plus
# counter updates waiting on a lock.
admitted_creates() {
  echo "(SELECT count(*) FROM baukit_trace_events WHERE seq > $1 AND line LIKE '%\"RequestGuarded\"%')
        + (SELECT count(*) FROM pg_stat_activity WHERE wait_event_type = 'Lock'
             AND query LIKE '%UPDATE sync_revisions%SET last_revision%')"
}

# Runs beside Playwright and writes the release reason to $OUT/barrier.reason.
erase_barrier_release() {
  local seq reason='the erase never reached the barrier'
  if barrier_polls "SELECT count(*) FROM pg_locks WHERE $BARRIER_LOCK AND NOT granted"; then
    seq=$(sql "SELECT last_value FROM baukit_trace_seq")
    reason='no request met the held erase'
    if barrier_polls "SELECT (SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND NOT granted
                                AND NOT ($BARRIER_LOCK))
                           + $(admitted_creates "$seq")"; then
      if [ "$(sql "SELECT $(admitted_creates "$seq")")" -gt 0 ]; then
        reason='a create was admitted while the erase held the subject lock'
      else
        reason='a create waited for the subject lock the erase held'
      fi
    fi
  fi
  echo "SELECT pg_advisory_unlock($ERASE_BARRIER_KEY);" >&7
  echo "$reason" >"$OUT/barrier.reason"
}

scenario_delete_during_sync() {
  local status=0 releaser
  erase_barrier_hold || return 1
  erase_barrier_release &
  releaser=$!
  # The proxy answers the deletion with a bare 404, which the fixed deleter must not take for success.
  E2E_ERASURE_STATE=failed playwright e2e/playwright.stack.config.ts --workers 1 e2e/stack/sync.spec.ts || status=$?
  wait "$releaser"
  exec 7>&-
  echo "erase barrier: $(cat "$OUT/barrier.reason")"
  grep -q '^a create ' "$OUT/barrier.reason" || return 1
  proxy_logged "answering a bare 404 to a user deletion" || return 1
  return "$status"
}

# The proxy's log proves that the fault reached Keycloak's client.
proxy_logged() {
  compose logs --no-color trace-idp-delay >"$OUT/idp-delay.log" 2>&1 || true
  grep -qF "$1" "$OUT/idp-delay.log" || { echo "the IdP proxy never logged: $1" >&2; return 1; }
}

scenario_refresh_cancel() {
  local status=0
  playwright e2e/playwright.faults.config.ts || status=$?
  compose logs --no-color trace-api >"$OUT/api.log" 2>&1 || true
  proxy_logged "releasing the held refresh answer" || return 1
  return "$status"
}

# The next run replaces the services and the Playwright report of a failed scenario.
keep_evidence() {
  compose logs --no-color --timestamps >"$OUT/services.log" 2>&1 || true
  [ ! -d "$FIXTURE/web/test-results" ] || cp -R "$FIXTURE/web/test-results" "$OUT/test-results"
}

collect() {
  compose run --rm trace-export >/dev/null
  (cd "$REPO" && "$BAUKIT_BIN" models trace --collect "$TRACES" --models models) >"$OUT/collect.log" 2>&1
}

report() {
  local status=$1
  echo "scenario=$SCENARIO revert=${REVERT:-none} collect_exit=$status"
  { grep '^ok' "$OUT/collect.log" || true; } | awk '{ split($2, path, "/"); count[path[length(path) - 1]]++ }
    END { for (model in count) printf "accepted %s %d\n", model, count[model] }' | sort
  grep -E '^(FAIL|line|event)' "$OUT/collect.log" | head -4 || true
}

rejected() { grep -qE "^FAIL +[^ ]*/$1/.*got (rejected|invalid) at line" "$OUT/collect.log"; }

finish_with() {
  echo "result=$1"
  decided=1
  exit "$2"
}

# Ends the run with the exit status the header lists.
verdict() {
  local model
  if [ -n "$REVERT" ] && rejected "$REVERT_MODEL"; then
    finish_with "the revert's model $REVERT_MODEL rejected a trace, as expected" 0
  fi
  ! rejected '[^/]*' || finish_with "collect rejected a trace" "$EXIT_REJECTED"
  [ "$collect_status" = 0 ] || finish_with "collect gave no verdict, see $OUT/collect.log" "$EXIT_SETUP"
  [ "$scenario_status" = 0 ] || finish_with "the scenario failed and no trace was rejected" "$EXIT_SCENARIO"
  for model in $(needed_models); do
    grep -q "^ok .*/$model/" "$OUT/collect.log" \
      || finish_with "collect accepted no $model trace" "$EXIT_NO_TRACE"
  done
  [ -z "$REVERT" ] || finish_with "$REVERT_MODEL accepted every trace of revert $REVERT" "$EXIT_NOT_REJECTED"
  finish_with "every trace accepted" 0
}

# Only finish_with names a result. A command that ends the script before it is a setup error, whatever its
# own status was.
decided=
trap 'status=$?; cleanup; [ -n "$decided" ] || status=$EXIT_SETUP; exit "$status"' EXIT
cleanup
prepare
scenario_status=0
case $SCENARIO in
  stack) playwright e2e/playwright.stack.config.ts || scenario_status=$? ;;
  refresh-cancel) scenario_refresh_cancel || scenario_status=$? ;;
  two-workers) scenario_two_workers || scenario_status=$? ;;
  worker-kill) scenario_worker_kill || scenario_status=$? ;;
  pg-restart) scenario_pg_restart || scenario_status=$? ;;
  f05) scenario_f05 || scenario_status=$? ;;
  sync) scenario_sync || scenario_status=$? ;;
  suite-peer-leaves) scenario_suite_peer_leaves || scenario_status=$? ;;
  delete-during-sync) scenario_delete_during_sync || scenario_status=$? ;;
  membership-cache) scenario_membership_cache || scenario_status=$? ;;
  suite-link) scenario_suite_link || scenario_status=$? ;;
  fixture-gate) scenario_fixture_gate || scenario_status=$? ;;
esac
echo "scenario_exit=$scenario_status"
[ "$scenario_status" = 0 ] || keep_evidence
collect_status=0
collect || collect_status=$?
report "$collect_status"
verdict
