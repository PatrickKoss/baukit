#!/bin/sh
# Builds every backend image, applies the migrations with the migrate image to a fresh database and
# runs the api image like the chart does, read-only and without capabilities, until /readyz answers
# 200. The containers share the network of a running PostgreSQL container, so the run creates no
# Docker network and publishes no port. It removes its containers and its database, also on failure
# or interrupt, and keeps the images and the build cache. Before each build it asks the registry for
# the images that the Dockerfile names, with retries, because BuildKit fails the whole build with the
# first reset connection there. For an image that it holds by digest, BuildKit sends one HEAD request
# at most, and the build goes on when the registry refuses it.
# NAME=VALUE lines in backend/image-smoke.env reach both containers, for values the product needs to
# start. @DATABASE_URL@ in a value becomes the URL of the fresh database, with the owner's login for the
# migrate image and a login without rights of its own for the api image. Redis starts when a value names
# redis://127.0.0.1:6379. Usage: sh scripts/backend-image-smoke.sh POSTGRES_CONTAINER
set -eu

postgres=${1:?usage: backend-image-smoke.sh POSTGRES_CONTAINER}
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd -P)
cd "$root"
app={{ context.app_name }}
env_prefix={{ context.app_env }}
run_id="$$-$(od -An -N4 -tx1 /dev/urandom | tr -d '[:space:]')"
run="$app-image-smoke-$run_id"
database="image_smoke_$(printf '%s' "$run_id" | tr - _)"
database_app="${database}_app"
app_role={{ context.app_crate }}_app
ready_attempts=240
ops_port=9090
work=$(mktemp -d)

# A session of its own keeps the next Ctrl-C at the terminal away from the docker client, which stops
# at a signal even when its parent ignores it, see
# https://pkg.go.dev/os/signal#hdr-Default_behavior_of_signals_in_Go_programs
in_own_session() {
  python3 -c 'import os, sys; os.setsid(); os.execvp(sys.argv[1], sys.argv[1:])' "$@"
}
on_server() {
  in_own_session docker exec -i "$postgres" psql --username postgres --quiet --no-psqlrc --set ON_ERROR_STOP=1 "$@"
}

cleanup() {
  trap '' HUP INT TERM
  in_own_session docker rm --force --volumes "$run-migrate" "$run-api" "$run-redis" >/dev/null 2>&1 || true
  on_server --command "DROP DATABASE IF EXISTS $database WITH (FORCE)" \
    --command "DROP ROLE IF EXISTS $database" --command "DROP ROLE IF EXISTS $database_app" >/dev/null 2>&1 || true
  rm -rf "$work"
}
cleanup_and_exit() {
  cleanup
  trap - EXIT
  exit "$1"
}
trap cleanup EXIT
trap 'cleanup_and_exit 129' HUP
trap 'cleanup_and_exit 130' INT
trap 'cleanup_and_exit 143' TERM

fail() {
  echo "backend image smoke: $1" >&2
  exit 1
}

manifest_value() {
  python3 -c '
import sys
import tomllib

value = tomllib.load(open("baukit.toml", "rb"))
for part in sys.argv[1].split("."):
    value = value.get(part, {})
print(value if value != {} else "")
' "$1"
}

# A product that uses a Baukit checkout needs it in the build context, at the path its Cargo.toml names.
prepare_context() {
  context=.
  [ "$(manifest_value dependencies.baukit.source)" = path ] || return 0
  baukit_path=$(manifest_value dependencies.baukit.path)
  context=$work/context
  mkdir -p "$context/backend" "$context/baukit"
  tar -C backend --exclude target -cf - . | tar -C "$context/backend" -xf -
  tar -C "$baukit_path" --exclude target -cf - . | tar -C "$context/baukit" -xf -
  cp limits.json "$context/limits.json"
  python3 - <<'PY' | tar --null -T - -cf - | tar -C "$context" -xf -
import sys
import tomllib

with open("baukit.toml", "rb") as source:
    image = tomllib.load(source).get("backend", {}).get("image", {})
for build_input in image.get("build_inputs", []):
    sys.stdout.write(build_input["source"] + "\0")
PY
}

# The stages that start the binary they are named after, which leaves out the image variants.
image_stages() {
  awk '$1 == "FROM" { stage = $4 } $1 == "ENTRYPOINT" && index($2, "\"/app/" stage "\"") { print stage }' \
    backend/Dockerfile
}

scoped_cache() {
  python3 - "$1" "$2" "$app" <<'PY'
import sys

spec, stage, app = sys.argv[1:4]
parts = [part.strip() for part in spec.split(",") if part.strip()]
kind = next((part.split("=", 1)[1] for part in parts if part.startswith("type=")), "")
if kind == "gha":
    for idx, part in enumerate(parts):
        if part.startswith("scope="):
            parts[idx] = f"{part}-{stage}"
            print(",".join(parts))
            raise SystemExit(0)
    parts.append(f"scope={app}-{stage}")
    print(",".join(parts))
    raise SystemExit(0)
if kind == "local":
    updated = False
    for idx, part in enumerate(parts):
        if part.startswith(("src=", "dest=")):
            key, value = part.split("=", 1)
            parts[idx] = f"{key}={value.rstrip('/')}/{stage}"
            updated = True
    if updated:
        print(",".join(parts))
        raise SystemExit(0)
if kind == "registry":
    for idx, part in enumerate(parts):
        if part.startswith("ref="):
            key, value = part.split("=", 1)
            parts[idx] = f"{key}={value}-{stage}"
            print(",".join(parts))
            raise SystemExit(0)
print(spec)
PY
}

resolve_images_with_retries() {
  bash scripts/docker-retry.sh sh scripts/docker.sh "$@" --call=outline "$context" >/dev/null
}

build_image() {
  stage=$1
  set -- --file backend/Dockerfile --target "$stage" --build-arg BACKEND_CONTEXT=backend \
    --tag "$app-$stage:image-smoke" --iidfile "$work/$stage.id"
  if [ "$context" != . ]; then
    set -- "$@" --build-arg BAUKIT_CONTEXT=baukit --build-arg "BAUKIT_DESTINATION=$baukit_path"
  fi
  if [ -z "${BAUKIT_BUILDKIT_CACHE_FROM:-}${BAUKIT_BUILDKIT_CACHE_TO:-}" ]; then
    resolve_images_with_retries build "$@"
    sh scripts/docker.sh build "$@" "$context"
    return
  fi
  if [ -n "${BAUKIT_BUILDX_BUILDER:-}" ]; then
    set -- --builder "$BAUKIT_BUILDX_BUILDER" "$@"
  fi
  set -- buildx build --load "$@"
  resolve_images_with_retries "$@"
  if [ -n "${BAUKIT_BUILDKIT_CACHE_FROM:-}" ]; then
    set -- "$@" --cache-from "$(scoped_cache "$BAUKIT_BUILDKIT_CACHE_FROM" "$stage")"
  fi
  if [ -n "${BAUKIT_BUILDKIT_CACHE_TO:-}" ]; then
    set -- "$@" --cache-to "$(scoped_cache "$BAUKIT_BUILDKIT_CACHE_TO" "$stage")"
  fi
  sh scripts/docker.sh "$@" "$context"
}

# The labels let a test-container reaper remove the container once this shell is gone.
start() {
  name=$1
  shift
  shell_path=$(readlink "/proc/$$/exe" 2>/dev/null || true)
  docker run --name "$run-$name" --network "container:$postgres" \
    --label dev.baukit.test=true \
    --label "dev.baukit.test.pid=$$" \
    --label "dev.baukit.test.started-at=$(date +%s)" \
    --label "dev.baukit.test.binary=${shell_path##*/}" \
    --label "dev.baukit.test.pid-ns=$(readlink /proc/self/ns/pid 2>/dev/null || true)" \
    --label "dev.baukit.test.host=$(uname -n)" \
    "$@"
}

# Runs an image by its id, because another checkout of the product may move the tag.
start_backend() {
  stage=$1
  shift
  start "$stage" --read-only --tmpfs /tmp --cap-drop ALL --security-opt no-new-privileges \
    --env-file "$work/$stage.env" "$@" "$(cat "$work/$stage.id")"
}

write_env() {
  database_url=$2
  (umask 077 && : >"$work/$1.env")
  cat >"$work/$1.env" <<ENV
${env_prefix}__DATABASE__URL=$database_url
${env_prefix}__HTTP__BIND_ADDRESS=127.0.0.1
${env_prefix}__OPS__BIND_ADDRESS=127.0.0.1
${env_prefix}__OPS__PORT=$ops_port
ENV
  [ ! -f backend/image-smoke.env ] || sed "s|@DATABASE_URL@|$database_url|g" backend/image-smoke.env >>"$work/$1.env"
}

# The tests on this server use $app_role too and may create it at the same moment. It stays, with the
# password that they expect.
create_database() {
  password=$(python3 -c 'import secrets; print(secrets.token_hex(16))')
  on_server <<SQL
DO \$\$ BEGIN
  CREATE ROLE $app_role LOGIN PASSWORD 'app' NOSUPERUSER NOBYPASSRLS;
EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL;
END \$\$;
CREATE ROLE $database_app LOGIN PASSWORD '$password' NOSUPERUSER NOCREATEDB NOREPLICATION NOBYPASSRLS NOCREATEROLE IN ROLE $app_role;
CREATE ROLE $database LOGIN PASSWORD '$password' NOSUPERUSER NOCREATEDB NOREPLICATION NOBYPASSRLS{% if context.postgres_owner_create_role %} CREATEROLE{% endif %};
CREATE DATABASE $database OWNER $database;
SQL
  write_env migrate "postgres://$database:$password@127.0.0.1:5432/$database"
  write_env api "postgres://$database_app:$password@127.0.0.1:5432/$database"
}

has_stage() {
  printf '%s\n' "$stages" | grep -qx "$1"
}

start_redis() {
  redis_image=$(sed -n 's/^ *image: \(redis:[^ ]*\)$/\1/p' compose.yaml | head -n 1)
  [ -n "$redis_image" ] || fail "compose.yaml names no redis image"
  docker image inspect "$redis_image" >/dev/null 2>&1 ||
    bash scripts/docker-retry.sh docker pull --quiet "$redis_image" >/dev/null
  start redis --detach "$redis_image" redis-server --bind 127.0.0.1 --save '' >/dev/null
  attempt=0
  until docker exec "$run-redis" redis-cli ping >/dev/null 2>&1; do
    attempt=$((attempt + 1))
    [ "$attempt" -lt "$ready_attempts" ] || fail "redis did not answer in time"
    sleep 0.5
  done
}

# Debian based PostgreSQL images have bash but no wget.
answers_ready() {
  docker exec -i "$postgres" sh -s "$ops_port" 2>/dev/null <<'PROBE'
if command -v wget >/dev/null; then
  exec wget -q -O /dev/null "http://127.0.0.1:$1/readyz"
fi
exec bash -c '
  exec 3<>"/dev/tcp/127.0.0.1/$1"
  printf "GET /readyz HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n" >&3
  read -r _ status _ <&3
  [ "$status" = 200 ]
' bash "$1"
PROBE
}

wait_ready() {
  attempt=0
  until answers_ready; do
    attempt=$((attempt + 1))
    if [ "$(docker inspect --format '{% raw %}{{.State.Running}}{% endraw %}' "$run-api")" != true ]; then
      docker logs "$run-api" >&2
      fail "the api image stopped before /readyz answered 200"
    fi
    if [ "$attempt" -ge "$ready_attempts" ]; then
      docker logs "$run-api" >&2
      fail "/readyz did not answer 200 in time"
    fi
    sleep 0.5
  done
}

stages=$(image_stages)
[ -n "$stages" ] || fail "backend/Dockerfile has no stage that starts /app/<stage>"
prepare_context
for stage in $stages; do
  build_image "$stage"
done

built=$(printf '%s\n' "$stages" | paste -sd ' ' -)

create_database
if has_stage migrate; then
  start_backend migrate || fail "the migrate image failed"
fi
if ! has_stage api; then
  echo "backend image smoke: built $built; no api stage to start"
  exit 0
fi
if grep -q '=redis://127\.0\.0\.1:6379' "$work/api.env"; then
  start_redis
fi
set -- --detach
[ ! -d config ] || set -- "$@" --volume "$root/config:/app/config:ro"
start_backend api "$@" >/dev/null
wait_ready
echo "backend image smoke: the api image answers /readyz; built $built"
