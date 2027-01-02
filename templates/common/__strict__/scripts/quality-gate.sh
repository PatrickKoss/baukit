#!/bin/sh
set -eu

repository_root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$repository_root"
PYTHONDONTWRITEBYTECODE=1
export PYTHONDONTWRITEBYTECODE

print_usage() {
  echo "usage: sh scripts/quality-gate.sh [--affected BASE | --tier full|release] [--only STEP[,STEP...]] [--plan] [--no-cache] [--no-compiler-cache] | --list-steps | --step NAME{% if context.backend %} | --test-postgres{% endif %}"
}

usage() {
  print_usage >&2
  exit 2
}

manifest_value() {
  python3 - "$@" <<'PY'
import sys
import tomllib

with open("baukit.toml", "rb") as source:
    value = tomllib.load(source)
try:
    for component in sys.argv[1].split("."):
        value = value[component]
except KeyError:
    if len(sys.argv) < 3:
        raise
    value = sys.argv[2]
if isinstance(value, bool):
    print(str(value).lower())
elif isinstance(value, list):
    for item in value:
        print(item)
else:
    print(value)
PY
}

if [ "$(manifest_value quality.profile)" != "strict" ]; then
  echo 'quality gate: baukit.toml does not select profile = "strict"' >&2
  exit 2
fi

temporary_paths=
remove_temporary_paths() {
  for temporary_path in $temporary_paths; do
    rm -rf "$temporary_path"
  done
}
checkout_staging_dir=
remove_checkout_staging_dir() {
  [ -z "$checkout_staging_dir" ] || rm -rf "$checkout_staging_dir"
  checkout_staging_dir=
}
# A shell runs a trap only after its foreground command has ended, but `wait` returns at a signal, see
# https://pubs.opengroup.org/onlinepubs/9699919799/utilities/V3_chap02.html#tag_18_11
waited_pid=
run_until_signal() {
  "$@" &
  waited_pid=$!
  waited_status=0
  wait "$waited_pid" || waited_status=$?
  waited_pid=
  return "$waited_status"
}
stop_waited_command() {
  [ -n "$waited_pid" ] || return 0
  kill "$waited_pid" 2>/dev/null || true
  wait "$waited_pid" 2>/dev/null || true
  waited_pid=
}
test_postgres_container=
# A session of its own keeps the next Ctrl-C at the terminal away from the docker client, which stops
# at a signal even when its parent ignores it, see
# https://pkg.go.dev/os/signal#hdr-Default_behavior_of_signals_in_Go_programs
in_own_session() {
  python3 -c 'import os, sys; os.setsid(); os.execvp(sys.argv[1], sys.argv[1:])' "$@"
}
remove_test_postgres() {
  [ -z "$test_postgres_container" ] || in_own_session docker rm --force --volumes "$test_postgres_container" >/dev/null 2>&1 || true
}
{% if context.backend %}# dash drops a signal that reaches a new child before it reset its traps, so a stop writes this file
# first and each child of step_fuzz looks for it, see
# https://git.kernel.org/pub/scm/utils/dash/dash.git/tree/src/trap.c?h=v0.5.12#n94
fuzz_stop_file=
fuzz_pids=
ended_pid=
exit_if_fuzz_stops() {
  [ ! -e "$fuzz_stop_file" ] || exit 143
}
stop_fuzz() {
  [ -n "$fuzz_stop_file" ] || return 0
  echo stopping >"$fuzz_stop_file" || true
  [ "${!:-}" = "$ended_pid" ] || fuzz_pids="$fuzz_pids $!"
  for pid in $fuzz_pids; do
    kill "$pid" 2>/dev/null || true
  done
  for pid in $fuzz_pids; do
    wait "$pid" 2>/dev/null || true
  done
}
{% endif %}test_redis_container=
remove_test_redis() {
  [ -z "$test_redis_container" ] || in_own_session docker rm --force --volumes "$test_redis_container" >/dev/null 2>&1 || true
}
clean_up() {
  trap '' HUP INT TERM
{% if context.backend %}  stop_fuzz
{% endif %}  stop_waited_command
  remove_checkout_staging_dir
  remove_temporary_paths
  remove_test_postgres
  remove_test_redis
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

baukit_remote=https://github.com/PatrickKoss/baukit.git
baukit_clone_waits='4 8 16 32'

try_baukit_clone() {
  run_until_signal git clone --quiet --branch "$1" --depth 1 "$baukit_remote" "$2" >&2 && return 0
  rm -rf "$2"
  return 1
}

# A clone exits 128 for a missing tag and for an outage, see
# https://git-scm.com/docs/git-ls-remote#Documentation/git-ls-remote.txt---exit-code for the status 2
baukit_tag_is_missing() {
  tag_status=0
  run_until_signal git ls-remote --exit-code --tags "$baukit_remote" "refs/tags/$1" >/dev/null || tag_status=$?
  [ "$tag_status" -eq 2 ]
}

stop_at_missing_tag() {
  if baukit_tag_is_missing "$1"; then
    echo "quality gate: the baukit remote $baukit_remote has no tag $1. Set template_version in baukit.toml to a released version and copy scripts/quality-gate.sh of that version." >&2
    return 1
  fi
}

clone_baukit_tag() {
  for wait_seconds in $baukit_clone_waits; do
    try_baukit_clone "$1" "$2" && return 0
    stop_at_missing_tag "$1" || return
    echo "quality gate: could not clone baukit $1, trying again in $wait_seconds s" >&2
    run_until_signal sleep "$wait_seconds"
  done
  try_baukit_clone "$1" "$2" && return 0
  stop_at_missing_tag "$1" || return
  echo "quality gate: the baukit remote $baukit_remote was unreachable; could not cache $1 at $checkout_dir. This is a network failure, not a gate failure; rerun the gate." >&2
  return 1
}

move_into_place() {
  python3 -c 'import os, sys; os.rename(sys.argv[1], sys.argv[2])' "$1" "$2"
}

cached_baukit_checkout() {
  checkout_dir=${XDG_CACHE_HOME:-$HOME/.cache}/baukit/checkouts/$1
  if [ ! -d "$checkout_dir" ]; then
    mkdir -p "${checkout_dir%/*}"
    checkout_staging_dir=$(mktemp -d "$checkout_dir.tmp.XXXXXX") || return
    if ! clone_baukit_tag "$1" "$checkout_staging_dir/checkout"; then
      remove_checkout_staging_dir
      return 1
    fi
    move_into_place "$checkout_staging_dir/checkout" "$checkout_dir" 2>/dev/null || true
    remove_checkout_staging_dir
    if [ ! -d "$checkout_dir" ]; then
      echo "quality gate: could not move the baukit $1 checkout to $checkout_dir" >&2
      return 1
    fi
  fi
  baukit_root=$checkout_dir
}

baukit_root=
use_baukit_root() {
  if [ -n "$baukit_root" ]; then
    return
  fi
  if [ "$(manifest_value dependencies.baukit.source)" = "path" ]; then
    baukit_root=$(CDPATH='' cd -- "$(manifest_value dependencies.baukit.path)/.." && pwd)
  else
    cached_baukit_checkout v{{ context.template_version }} || exit 2
  fi
  MISE_TRUSTED_CONFIG_PATHS="$baukit_root${MISE_TRUSTED_CONFIG_PATHS:+:$MISE_TRUSTED_CONFIG_PATHS}"
  export MISE_TRUSTED_CONFIG_PATHS
}

{% if context.backend %}if git rev-parse --verify HEAD >/dev/null 2>&1; then
  has_git_history=true
else
  has_git_history=false
fi

{% endif %}base_revision=
use_base_revision() {
  base_revision=${BAUKIT_BASE_REVISION:-${BAUKIT_GATE_BASE:-}}
  if [ -z "$base_revision" ]; then
    base_revision=$(git merge-base HEAD origin/main 2>/dev/null || git rev-parse --verify --quiet HEAD^ 2>/dev/null || git rev-list --max-parents=0 HEAD 2>/dev/null || true)
  fi
  if [ -z "$base_revision" ]; then
    echo "quality gate: set BAUKIT_BASE_REVISION to compare with a base revision" >&2
    exit 2
  fi
}

gate_mode=${BAUKIT_GATE_MODE:-full}
gate_log_dir=${BAUKIT_GATE_LOG_DIR:-.quality-gate}
case $gate_log_dir in
  /*) ;;
  *) gate_log_dir=$repository_root/$gate_log_dir ;;
esac
{% if context.backend or context.mobile %}workers=${BAUKIT_GATE_WORKERS:-2}
{% endif %}{% if context.web or context.pwa %}PLAYWRIGHT_BROWSERS_PATH=${PLAYWRIGHT_BROWSERS_PATH:-${XDG_CACHE_HOME:-$HOME/.cache}/ms-playwright}
case $PLAYWRIGHT_BROWSERS_PATH in
  /*) ;;
  *) PLAYWRIGHT_BROWSERS_PATH=$repository_root/$PLAYWRIGHT_BROWSERS_PATH ;;
esac
export PLAYWRIGHT_BROWSERS_PATH
{% endif %}{% if context.web or context.mobile %}pnpm_package=$(python3 -c 'import json; print(json.load(open("{{ "web" if context.web else "mobile" }}/package.json"))["packageManager"].split("+")[0])')
{% endif %}
# Every step reports what it checked through `count`, or runs a script under `counted` that reports
# it. A step with no report, or one that checked nothing, fails in gate_counts.py finish. The file's
# path stays out of the steps' environment, so a gate script that a test runs cannot write to it.
count() { BAUKIT_GATE_COUNTS=$counts_file python3 scripts/gate_counts.py "$@"; }
counted() { BAUKIT_GATE_COUNTS=$counts_file "$@"; }
run_counted_step() {
  counts_file=$gate_log_dir/counts/$1
  mkdir -p "$gate_log_dir/counts"
  rm -f "$counts_file" "$counts_file.json"
  case $1 in
    android-*) ;;
    *) unset DISPLAY WAYLAND_DISPLAY ;;
  esac
  "step_$(printf %s "$1" | tr - _)"
  count finish "$1" baukit.toml
}
use_playwright_report() {
  playwright_report=$gate_log_dir/counts/$1.playwright.json
  rm -f "$playwright_report"
  PLAYWRIGHT_HTML_OPEN=never
  PLAYWRIGHT_JSON_OUTPUT_FILE=$playwright_report
  export PLAYWRIGHT_HTML_OPEN PLAYWRIGHT_JSON_OUTPUT_FILE
}
{% if context.web or context.mobile or (context.backend and context.auth_enabled) %}
# Runs a `node --test` command and counts its tests. $1 names the report.
run_node_tests() {
  node_report=$gate_log_dir/counts/$1.xml
  shift
  rm -f "$node_report"
  NODE_OPTIONS="--test-reporter=spec --test-reporter-destination=stdout --test-reporter=junit --test-reporter-destination=\"$node_report\"" "$@"
  count junit "$node_report"
}
{% endif %}
require_node_modules() {
  [ -d "$1/node_modules" ] && return 0
  echo "gate: $1/node_modules is missing; run 'sh scripts/quality-gate.sh --step $2' first" >&2
  return 1
}

has_token() {
  case " ${BAUKIT_GATE_TOKENS:-} " in
    *" $1 "*) return 0 ;;
  esac
  return 1
}

# Prints the files under these pathspecs that differ from the base of an affected run.
changed_since_base() {
  git diff --name-only --merge-base "$BAUKIT_GATE_BASE" -- "$@" \
    && git ls-files --others --exclude-standard -- "$@"
}

# Prints the files under a folder, without Markdown, that the base has and this tree doesn't.
# Jest and Vitest look for the tests that import a changed file and find none for a deleted one.
deleted_since_base() {
  git diff --name-only --no-renames --diff-filter=D --merge-base "$BAUKIT_GATE_BASE" \
    -- "$1" ":(exclude,glob)$1/**/*.md"
}

list_steps() {
  cat <<STEPS
{% if context.backend %}openapi fast - always -
rust-fmt fast - always -
migrations fast - always -
{% endif %}scripts-tests fast - always -
test-inventory fast - always -
markdown-links fast - always -
preflight fast - always -
baukit-doctor fast - always -
baukit-check fast - always -
models fast - always -
models-inductive fast - always -
workflow-lint fast - always -
secret-scan fast - always -
osv fast - always -
{% if context.backend %}cargo-deny fast - always -
deploy-values fast - selected -
contract-breaking fast - always -
mutants mutants - always -
{% endif %}python-lint fast - always -
shell-lint fast - always -
metric-names fast - always -
{% if context.web %}spec-purposes fast - always -
{% endif %}{% if context.backend %}rust-clippy backend - always -
rust-msrv backend - selected -
rust-tests backend - selected -
rust-doctests backend - selected -
deploy-config backend - selected -
model-traces backend {% if context.web and context.mobile %}web-install,mobile-install${model_traces_after:+,$model_traces_after}{% elif context.web %}web-install${model_traces_after:+,$model_traces_after}{% elif context.mobile %}mobile-install${model_traces_after:+,$model_traces_after}{% else %}${model_traces_after:--}{% endif %} selected models
fuzz fuzz - selected -
images images - always -
{% if context.auth_oidc %}keycloak-browser keycloak-browser - selected -
{% endif %}{% endif %}{% if context.web %}web-install web - always -
web-build web web-install{% if context.backend %},openapi{% endif %} selected web-e2e,playwright
web-lint web web-install always -
web-unit web web-install selected web-e2e
{% if not context.backend %}model-traces web web-install{% if context.mobile %},mobile-install{% endif %}${model_traces_after:+,$model_traces_after} selected models
{% endif %}web-service-worker web web-build selected -
{% if context.auth_enabled and not context.auth_oidc %}web-bundle web web-build selected -
{% endif %}playwright web web-build selected web-e2e,playwright
webkit-repeats web playwright selected web-e2e,playwright
{% endif %}{% if context.mobile %}mobile-install mobile - always -
mobile-typecheck mobile mobile-install{% if context.backend %},openapi{% endif %} always -
mobile-lint mobile mobile-install always -
maestro-lint mobile mobile-install selected -
native-lint mobile mobile-install selected -
expo-doctor mobile mobile-install selected -
mobile-unit mobile mobile-install selected -
{% if not context.backend and not context.web %}model-traces mobile mobile-install${model_traces_after:+,$model_traces_after} selected models
{% endif %}{% if not context.web %}mobile-service-worker mobile mobile-install selected -
{% endif %}{% if context.auth_enabled and not context.auth_oidc %}mobile-bundle mobile mobile-install selected -
{% endif %}ios-check mobile mobile-install selected -
android-build mobile mobile-install{% if context.backend %},openapi{% endif %} selected -
native-unit mobile mobile-install selected -
android-boot mobile android-build selected android-e2e
android-e2e mobile android-boot selected -
{% endif %}STEPS
{% if context.web or context.mobile %}  echo "ts-format lint-audit {{ "web-install" if context.web else "mobile-install" }} always -"
  echo "ts-unused lint-audit {{ "web-install,mobile-install" if context.web and context.mobile else ("web-install" if context.web else "mobile-install") }} always -"
  echo "ts-duplicates lint-audit {{ "web-install" if context.web else "mobile-install" }} always -"
  echo "lint-audit lint-audit {{ "web-install,mobile-install" if context.web and context.mobile else ("web-install" if context.web else "mobile-install") }}${lint_audit_after:+,$lint_audit_after} always -"
{% endif %}  if [ "$(manifest_value quality.full_stack_e2e)" = "true" ]; then
    echo "full-stack-e2e stack {{ "web-install" if context.web else "-" }} selected -"
  fi
{% if context.backend %}  if [ -n "$(kani_crates)" ]; then
    echo "kani kani - always -"
  fi
{% endif %}  if command -v local_steps >/dev/null 2>&1; then
    local_steps
  fi
}

step_scripts_tests() {
  set -- scripts/reconcile-env.test.py \
    scripts/lockfiles.test.py \
    scripts/repo-lint.test.py \
    scripts/rust-toolchain-pin.test.py \
    scripts/osv-resolved-lock.test.py \
    scripts/process_runner.test.py \
    scripts/check-markdown-links.test.py \
    scripts/gate.test.py \
    scripts/gate_disk.test.py \
    scripts/gate_admission.test.py \
    scripts/gate_compiler.test.py \
    scripts/gate_sched.test.py \
    scripts/gate_host.test.py \
    scripts/gate_main_branch.test.py \
    scripts/gate_keeper.test.py \
    scripts/gate_locks.test.py \
    scripts/gate_results.test.py \
    scripts/gate_images.test.py \
    scripts/gate_readers.test.py \
    scripts/gate_remote.test.py \
    scripts/gate_timing.test.py \
    scripts/gate_counts.test.py \
    scripts/stack_ports.test.py \
    scripts/step_count.test.py \
    scripts/test-inventory.test.py
{% if context.backend %}  set -- "$@" scripts/mutants.test.py \
    scripts/nightly-issue.test.py \
    scripts/contract-breaking.test.py \
    scripts/backend-image-inputs.test.py \
    scripts/rust-builder.test.py \
    scripts/backend-image-smoke.test.py
{% endif %}{% if context.backend and not context.gitops.external_release %}  set -- "$@" scripts/gitops-pins.test.py \
    scripts/release-dry-run.test.py
{% endif %}{% if context.web %}  set -- "$@" scripts/with-loopback-network.test.py \
    scripts/web-image-entrypoint.test.py
{% endif %}  count tests "$@"
{% if context.backend and context.auth_enabled %}  count discover scripts/tests 'test_*.py'
  run_node_tests keycloak-theme node --test scripts/tests/keycloak_accessibility.test.mjs \
    scripts/tests/keycloak_theme_preferences.test.mjs \
    scripts/tests/keycloak_theme_product.test.mjs
{% endif %}}

step_test_inventory() { counted python3 scripts/test-inventory.py; }

step_markdown_links() {
  counted python3 scripts/check-markdown-links.py README.md CLAUDE.md AGENTS.md docs
}

step_preflight() {
{% if context.web %}  BAUKIT_PREFLIGHT_PLAYWRIGHT=0 sh scripts/preflight.sh
{% else %}  sh scripts/preflight.sh
{% endif %}  count uncounted "checks that the tools and ports of this machine are ready"
}

run_baukit_cli() (
  cli_target=${BAUKIT_CLI_TARGET_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/baukit/cli-target/v{{ context.template_version }}}
  mkdir -p "$cli_target" || exit
  exec 9>"$cli_target/baukit-cli.lock"
  cli=$(python3 scripts/baukit_cli.py "$baukit_root" "$cli_target" "$cli_target/baukit-cli.lock") || exit
  exec "$cli" "$@" 9>&-
)

step_baukit_doctor() {
  use_baukit_root
  run_baukit_cli doctor
{% if context.web %}  run_baukit_cli generate dockerfile --check
{% endif %}  count uncounted "baukit doctor prints its checks as text"
}

step_baukit_check() {
  use_baukit_root
  deploy_tools=${BAUKIT_TOOLS_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/baukit/tools}
  if [ -f deploy/values.yaml ] || [ -d deploy/gitops ]; then
    BAUKIT_TOOLS_DIR=$deploy_tools "$baukit_root/scripts/install-deploy-tools.sh" --only helm,kustomize,kyverno
  fi
  set -- agent-docs file-size portable-paths suppressions lints patterns operability observability template-files fuzz-lockfile security security-txt policy trace-build proofs protocols overflow login-theme data-inventory maintenance compliance runbooks test-programs
  docs_policy=$(manifest_value quality.docs_policy off)
  if [ "$docs_policy" = enforce ]; then
    set -- "$@" docs
  fi
  PATH="$deploy_tools/bin:$PATH" BAUKIT_ROOT=$baukit_root run_baukit_cli check "$@" --root .
  count checked "$#" rules
}

step_models() {
  use_baukit_root
  BAUKIT_TOOLS_DIR=${BAUKIT_TOOLS_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/baukit/tools}
  export BAUKIT_TOOLS_DIR
  run_baukit_cli models check
  count files "model configurations" 'models/*.cfg'
}

has_traced_model() {
  [ -f models/verify.toml ] \
    || [ -n "$(find models -mindepth 2 -maxdepth 2 \( -name '*Trace.tla' -o -type d -name traces \) 2>/dev/null)" ]
}

verify_models() {
  if ! has_traced_model; then
    echo "quality gate: no model under models/ has a trace spec"
    count empty "no model under models/ has a trace spec"
    return
  fi
  use_baukit_root
  BAUKIT_TOOLS_DIR=${BAUKIT_TOOLS_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/baukit/tools}
  export BAUKIT_TOOLS_DIR
{% if context.backend %}  start_test_postgres
{% endif %}  counted run_baukit_cli models verify "$@"
}

step_model_traces() { verify_models; }

# model-mutants is not in --list-steps: the nightly workflow runs it.
step_model_mutants() {
{% if context.web %}  if model_tests_need web; then
    BAUKIT_PLAYWRIGHT_IMAGE=1 sh scripts/quality-gate.sh --step web-install
  fi
{% endif %}{% if context.mobile %}  if model_tests_need mobile; then
    sh scripts/quality-gate.sh --step mobile-install
  fi
{% endif %}  if has_traced_model; then
    for earlier in $(printf %s "${model_traces_after:-}" | tr , ' '); do
      sh scripts/quality-gate.sh --step "$earlier"
    done
  fi
  verify_models --mutants
}
{% if context.web or context.mobile %}
model_tests_need() {
  if [ -n "${model_traces_after:-}" ]; then
    has_traced_model
    return
  fi
  [ -f models/verify.toml ] \
    && grep -Eq "^[^#]*[^#[:alnum:]_-]$1([^[:alnum:]_-]|\$)" models/verify.toml
}
{% endif %}
step_models_inductive() {
  counted sh scripts/models-inductive.sh
}

step_workflow_lint() {
  counted sh scripts/repo-lint.sh workflow-lint
}

step_secret_scan() {
  counted sh scripts/repo-lint.sh secret-scan
}

step_osv() {
  counted sh scripts/repo-lint.sh osv
}

step_cargo_deny() {
  counted sh scripts/repo-lint.sh deny
}

step_deploy_values() {
  use_baukit_root
  install_render_tools
  PATH="$deploy_tools/bin:$PATH" deploy_values_python "$baukit_root/scripts/check-deploy-values.py" \
    {% if context.gitops.external_release %}--external-release {% endif %}. "$baukit_root/deploy/chart/baukit-app"
}

step_deploy_config() {
  use_baukit_root
  install_render_tools
  binaries=${CARGO_TARGET_DIR:-backend/target}/debug
  cargo build --manifest-path backend/Cargo.toml --workspace --bins
  PATH="$deploy_tools/bin:$PATH" deploy_values_python "$baukit_root/scripts/check-deploy-config.py" \
    {% if context.gitops.external_release %}--external-release {% endif %}. "$baukit_root/deploy/chart/baukit-app" "$binaries"
}

install_render_tools() {
  deploy_tools=${BAUKIT_TOOLS_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/baukit/tools}
  BAUKIT_TOOLS_DIR=$deploy_tools "$baukit_root/scripts/install-deploy-tools.sh" --only helm,kustomize
}

deploy_values_python() {
  if [ -f pyproject.toml ] && [ -f uv.lock ]; then
    counted uv run --locked --project . python3 "$@"
  else
    counted uv run --no-project --with PyYAML==6.0.3 python3 "$@"
  fi
}

step_python_lint() {
  counted sh scripts/repo-lint.sh python-lint
}

step_shell_lint() {
  counted sh scripts/repo-lint.sh shell-lint
}

step_metric_names() {
  if [ ! -f deploy/observability/product-metrics.txt ]; then
    echo "quality gate: no deploy/observability/product-metrics.txt"
    count checked 0 product metrics
    return
  fi
  use_baukit_root
  counted python3 "$baukit_root/deploy/observability/lint/check-metric-names.py" \
    --observability-root deploy/observability \
    --allowlist deploy/observability/product-metrics.txt \
    --runbooks docs/runbooks --require-used
}

step_full_stack_e2e() {
  test -f scripts/full-stack-e2e.sh || {
    echo "quality gate: full_stack_e2e requires scripts/full-stack-e2e.sh" >&2
    exit 2
  }
  use_playwright_report full-stack-e2e
  counted sh scripts/full-stack-e2e.sh
  if [ -f "$playwright_report" ] && [ ! -s "$counts_file" ]; then
    count playwright "$playwright_report"
  fi
}
{% if context.backend %}
step_rust_fmt() {
  cargo fmt --manifest-path backend/Cargo.toml --all --check
  count cargo-targets backend/Cargo.toml
}

step_rust_clippy() {
  cargo clippy --manifest-path backend/Cargo.toml --all-targets -- -D warnings
  count cargo-targets backend/Cargo.toml
}

step_rust_msrv() {
  rust_version=$(python3 - <<'PY'
import re

text = open("backend/Cargo.toml", encoding="utf-8").read()
match = re.search(r'^\s*rust-version\s*=\s*"([^"]+)"', text, re.MULTILINE)
if match is None:
    raise SystemExit("backend/Cargo.toml declares no rust-version")
print(match.group(1))
PY
)
  cargo "+$rust_version" check --manifest-path backend/Cargo.toml --workspace --all-targets --locked --target-dir backend/target/msrv
  count cargo-targets backend/Cargo.toml
}

test_postgres_ready_attempts=120

# A test-container reaper keeps a container while its pid label runs the executable its binary
# label names, so the label holds this shell.
test_postgres_shell() {
  shell_path=$(readlink "/proc/$$/exe" 2>/dev/null || true)
  printf '%s\n' "${shell_path##*/}"
}

# The image of the postgres service in compose.yaml, so the tests and the image check run on the
# database the product develops against.
compose_postgres_image() {
  awk '/^  [^ #]/ { service = $1 } service == "postgres:" && $1 == "image:" { print $2; exit }' compose.yaml
}

compose_redis_image() {
  [ -f compose.yaml ] || return 0
  awk '/^  [^ #]/ { service = $1 } service == "redis:" && $1 == "image:" { print $2; exit }' compose.yaml
}

start_test_redis() {
  test_redis_image=$(compose_redis_image)
  [ -n "$test_redis_image" ] || return 0
  test_redis_container="{{ context.app_name }}-test-redis-$$-$(od -An -N4 -tx1 /dev/urandom | tr -d '[:space:]')"
  bash scripts/docker-retry.sh docker run --detach --name "$test_redis_container" \
    --label dev.baukit.test=true \
    --label "dev.baukit.test.pid=$$" \
    --label "dev.baukit.test.started-at=$(date +%s)" \
    --label "dev.baukit.test.binary=$(test_postgres_shell)" \
    --label "dev.baukit.test.pid-ns=$(readlink /proc/self/ns/pid 2>/dev/null || true)" \
    --label "dev.baukit.test.host=$(uname -n)" \
    --publish 127.0.0.1::6379 \
    "$test_redis_image" \
    redis-server --save "" --appendonly no >/dev/null
  attempt=0
  until docker exec "$test_redis_container" redis-cli ping >/dev/null 2>&1; do
    attempt=$((attempt + 1))
    if [ "$attempt" -ge "$test_postgres_ready_attempts" ]; then
      echo "quality gate: the shared test Redis server never became ready" >&2
      docker logs "$test_redis_container" >&2 || true
      exit 1
    fi
    sleep 1
  done
  port=$(docker port "$test_redis_container" 6379/tcp | sed -n '1s/.*://p')
  BAUKIT_TEST_REDIS_URL="redis://127.0.0.1:$port"
  export BAUKIT_TEST_REDIS_URL
}

# Starts one PostgreSQL server for the test run. Each baukit-test PostgreSQL fixture creates its
# own database on it instead of starting a container; fixtures that call with_own_container()
# still start their own. The EXIT trap removes the server.
start_test_postgres() {
  test_postgres_image=$(compose_postgres_image)
  if [ -z "$test_postgres_image" ]; then
    echo "quality gate: compose.yaml names no image for its postgres service" >&2
    exit 1
  fi
  test_postgres_container="{{ context.app_name }}-test-postgres-$$-$(od -An -N4 -tx1 /dev/urandom | tr -d '[:space:]')"
  bash scripts/docker-retry.sh docker run --detach --name "$test_postgres_container" \
    --label dev.baukit.test=true \
    --label "dev.baukit.test.pid=$$" \
    --label "dev.baukit.test.started-at=$(date +%s)" \
    --label "dev.baukit.test.binary=$(test_postgres_shell)" \
    --label "dev.baukit.test.pid-ns=$(readlink /proc/self/ns/pid 2>/dev/null || true)" \
    --label "dev.baukit.test.host=$(uname -n)" \
    --env POSTGRES_PASSWORD=postgres \
    --publish 127.0.0.1::5432 \
    "$test_postgres_image" \
    -c max_connections=2000 -c fsync=off -c synchronous_commit=off -c full_page_writes=off >/dev/null
  attempt=0
  until docker exec "$test_postgres_container" pg_isready --host 127.0.0.1 --username postgres >/dev/null 2>&1; do
    attempt=$((attempt + 1))
    if [ "$attempt" -ge "$test_postgres_ready_attempts" ]; then
      echo "quality gate: the shared test PostgreSQL server never became ready" >&2
      docker logs "$test_postgres_container" >&2 || true
      exit 1
    fi
    sleep 1
  done
  port=$(docker port "$test_postgres_container" 5432/tcp | sed -n '1s/.*://p')
  BAUKIT_TEST_POSTGRES_SERVER_URL="postgres://postgres:postgres@127.0.0.1:$port/postgres"
  export BAUKIT_TEST_POSTGRES_SERVER_URL
}

use_nextest_report() {
  nextest_report=$gate_log_dir/counts/nextest.xml
  nextest_config=$gate_log_dir/counts/nextest.toml
  rm -f "$nextest_report"
  printf '[profile.default.junit]\npath = "%s"\n' "$nextest_report" >"$nextest_config"
}

step_rust_tests() {
  nextest_threads=${NEXTEST_TEST_THREADS:-$(manifest_value gate.nextest-threads 8)}
  use_nextest_report
  if [ "$gate_mode" = affected ]; then
    case "${BAUKIT_GATE_RUST_PACKAGES:-all}" in
      all | none) set -- --workspace ;;
      *)
        set --
        for package in $BAUKIT_GATE_RUST_PACKAGES; do
          set -- "$@" --package "$package"
        done
        ;;
    esac
    cargo nextest run --manifest-path backend/Cargo.toml "$@" --all-targets --no-run
    start_test_postgres
    start_test_redis
    cargo nextest run --manifest-path backend/Cargo.toml "$@" --all-targets \
      --run-ignored all --no-fail-fast --test-threads "$nextest_threads" \
      --tool-config-file "baukit:$nextest_config"
    count junit "$nextest_report"
    return
  fi
  coverage_lines=$(manifest_value quality.backend_coverage_lines)
  CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$PWD/backend/target}/llvm-cov-target
  export CARGO_TARGET_DIR
  coverage_env=$(cargo llvm-cov show-env --manifest-path backend/Cargo.toml --sh)
  eval "$coverage_env"
  cargo llvm-cov clean --workspace --manifest-path backend/Cargo.toml
  cargo nextest run --manifest-path backend/Cargo.toml --workspace --all-targets --no-run
  start_test_postgres
  start_test_redis
  cargo nextest run --manifest-path backend/Cargo.toml --workspace --all-targets \
    --run-ignored all --no-fail-fast --test-threads "$nextest_threads" \
    --tool-config-file "baukit:$nextest_config"
  count junit "$nextest_report"
  cargo llvm-cov report --manifest-path backend/Cargo.toml \
    --fail-under-lines "$coverage_lines" --ignore-filename-regex 'src/bin/'
  cargo llvm-cov report --manifest-path backend/Cargo.toml \
    --ignore-filename-regex 'src/bin/' --html --output-dir backend/target/llvm-cov
  mkdir -p backend/target/llvm-cov
  cargo llvm-cov report --manifest-path backend/Cargo.toml \
    --ignore-filename-regex 'src/bin/' --lcov \
    --output-path backend/target/llvm-cov/lcov.info
}

step_rust_doctests() {
  cargo test --manifest-path backend/Cargo.toml --workspace --doc
  count cargo-tests backend/Cargo.toml --workspace --doc
}

# Fails on a backend/fuzz/budgets.txt line whose target does not exist or whose seconds are not a positive integer.
check_fuzz_budgets() {
  [ -f budgets.txt ] || return 0
  sed 's/#.*//' budgets.txt | while read -r name value extra; do
    [ -n "$name" ] || continue
    if ! printf '%s\n' "$fuzz_targets" | grep -qx -- "$name"; then
      echo "quality gate: backend/fuzz/budgets.txt names unknown target '$name'" >&2
      exit 2
    fi
    case $value in
      '' | *[!0-9]* | 0) ;;
      *) [ -n "$extra" ] || continue ;;
    esac
    echo "quality gate: backend/fuzz/budgets.txt gives $name '$value $extra', not a positive integer" >&2
    exit 2
  done
}

# BAUKIT_FUZZ_SECONDS for every target, else the target's budgets.txt line, else 30.
fuzz_budget() {
  if [ -n "${BAUKIT_FUZZ_SECONDS:-}" ]; then
    echo "$BAUKIT_FUZZ_SECONDS"
    return
  fi
  budget=''
  [ ! -f budgets.txt ] || budget=$(sed 's/#.*//' budgets.txt | awk -v t="$1" '$1 == t { print $2 }')
  echo "${budget:-30}"
}

# Runs one cargo-fuzz target in backend/fuzz for its budget; new inputs go to scratch.
fuzz_target() {
  target=$1
  fuzz_seconds=$(fuzz_budget "$target")
  mkdir -p "corpus/$target" "artifacts/$target" "$fuzz_scratch/$target" || return
  echo "quality gate: fuzz $target for ${fuzz_seconds}s"
  fuzz_status=0
  (
    exit_if_fuzz_stops
    exec cargo "+$fuzz_toolchain" fuzz run --target "$host" "$target" "$fuzz_scratch/$target" "corpus/$target" -- \
      -max_total_time="$fuzz_seconds" \
      -artifact_prefix="artifacts/$target/"
  ) &
  wait "$!" || fuzz_status=$?
  ended_pid=$!
  return "$fuzz_status"
}

# Prints a target's seconds and, under the gate, appends `fuzz:<target> <seconds>` to timings.txt.
report_fuzz_seconds() {
  echo "quality gate: fuzz $1 took $2 s"
  if [ -n "${BAUKIT_GATE_LOG_DIR:-}" ]; then
    echo "fuzz:$1 $2" >>"$BAUKIT_GATE_LOG_DIR/timings.txt"
  fi
}

# Worker $1 of $fuzz_jobs runs every target whose position modulo $fuzz_jobs is $1.
fuzz_worker() {
  fuzz_pids=
  ended_pid=${!:-}
  trap 'trap "" HUP INT TERM; stop_fuzz; exit 143' HUP INT TERM
  exit_if_fuzz_stops
  position=0
  for name in $fuzz_targets; do
    position=$((position + 1))
    [ $((position % fuzz_jobs)) -eq "$1" ] || continue
    status=0
    started=$(date +%s)
    if [ "$fuzz_jobs" -eq 1 ]; then
      fuzz_target "$name" || status=$?
      report_fuzz_seconds "$name" $(($(date +%s) - started))
    else
      fuzz_target "$name" >"$fuzz_state/$name.log" 2>&1 || status=$?
      report_fuzz_seconds "$name" $(($(date +%s) - started)) >>"$fuzz_state/$name.log"
    fi
    [ "$status" -ne 0 ] || : >"$fuzz_state/$name.passed"
  done
}

# Runs every target in backend/fuzz, BAUKIT_FUZZ_JOBS (default $workers) at once, and fails on any crash.
step_fuzz() {
  fuzz_jobs=${BAUKIT_FUZZ_JOBS:-$workers}
  case $fuzz_jobs in
    '' | *[!0-9]* | 0)
      echo "quality gate: BAUKIT_FUZZ_JOBS must be a positive integer, got '$fuzz_jobs'" >&2
      return 2
      ;;
  esac
  cargo fmt --manifest-path backend/fuzz/Cargo.toml --all --check
  fuzz_scratch="${BAUKIT_GATE_LOG_DIR:-$(pwd)/.quality-gate}/fuzz-corpus"
  fuzz_state="${BAUKIT_GATE_LOG_DIR:-$(pwd)/.quality-gate}/fuzz-state"
  rm -rf "$fuzz_scratch" "$fuzz_state"
  mkdir -p "$fuzz_state"
  cd backend/fuzz
  # The fuzz lockfile is not committed: start from the backend's resolution, not the newest crates.
  cp ../Cargo.lock Cargo.lock
  # A nightly without a date broke a dependency overnight: https://github.com/rust-lang/rust/issues/168350
  fuzz_toolchain=nightly-2026-12-28
  rustc "+$fuzz_toolchain" -vV >/dev/null 2>&1 || rustup toolchain install "$fuzz_toolchain" --profile minimal
  # cargo-fuzz defaults --target to the triple it was built for; prebuilt binaries are musl.
  host=$(rustc "+$fuzz_toolchain" -vV | sed -n 's/^host: //p')
  cargo "+$fuzz_toolchain" fuzz build --target "$host"
  fuzz_targets=$(cargo "+$fuzz_toolchain" fuzz list)
  check_fuzz_budgets
  # The verdict comes from the .passed markers, so a worker's own exit status is not needed.
  fuzz_pids=''
  ended_pid=${!:-}
  fuzz_stop_file=$fuzz_state/stop
  worker=0
  while [ "$worker" -lt "$fuzz_jobs" ]; do
    fuzz_worker "$worker" &
    fuzz_pids="$fuzz_pids $!"
    worker=$((worker + 1))
  done
  for pid in $fuzz_pids; do
    wait "$pid" || true
  done
  fuzz_stop_file=''
  if [ "$fuzz_jobs" -gt 1 ]; then
    for name in $fuzz_targets; do
      [ ! -e "$fuzz_state/$name.log" ] || cat "$fuzz_state/$name.log"
    done
  fi
  failed=''
  for name in $fuzz_targets; do
    [ -e "$fuzz_state/$name.passed" ] || failed="$failed $name"
  done
  cd "$repository_root"
  if [ -n "$failed" ]; then
    echo "quality gate: fuzz crashes in:$failed (inputs under backend/fuzz/artifacts/)" >&2
    return 1
  fi
  find "$fuzz_state" -name '*.passed' | count lines fuzz targets
}

kani_version=0.68.0

# Installs the pinned Kani into .tools/ on first use. Worktrees share ~/.kani, so the lock keeps two installs apart.
use_kani() {
  kani_root=$repository_root/.tools/kani-$kani_version
  kani_lock=${XDG_CACHE_HOME:-$HOME/.cache}/baukit/kani-setup.lock
  mkdir -p "$kani_root" "${kani_lock%/*}"
  echo '*' >"$repository_root/.tools/.gitignore"
  if [ ! -x "$kani_root/bin/cargo-kani" ]; then
    flock "$kani_lock" cargo install --locked --root "$kani_root" --version "$kani_version" kani-verifier
  fi
  PATH=$kani_root/bin:$PATH
  export PATH
  flock "$kani_lock" cargo kani --version
}

kani_crates() {
  grep -rl --include='*.rs' 'cfg(kani)' backend/crates 2>/dev/null | cut -d/ -f3 | sort -u
}

# Runs every harness of crate $1 and fails when Kani verified fewer than the source declares.
verify_kani_crate() {
  kani_log=${BAUKIT_GATE_LOG_DIR:-$repository_root/.quality-gate}/kani-$1.log
  mkdir -p "${kani_log%/*}"
  status=0
  {
    cd backend
    cargo kani -p "$1" -Z unstable-options --harness-timeout "${BAUKIT_KANI_HARNESS_SECONDS:-60}s" || status=$?
    cd "$repository_root"
  } >"$kani_log" 2>&1
  cat "$kani_log"
  [ "$status" -eq 0 ] || return "$status"
  counted python3 "$baukit_root/scripts/list-proofs.py" --root backend --kani-log "$1" "$kani_log"
}

step_kani() {
  set --
  for crate in $(kani_crates); do
    case " ${BAUKIT_GATE_RUST_PACKAGES:-all} " in
      " all " | *" $crate "*) set -- "$@" "$crate" ;;
    esac
  done
  if [ "$#" -eq 0 ]; then
    echo "quality gate: no crate to verify with kani"
    count empty "the change touches no crate with a proof"
    return 0
  fi
  use_baukit_root
  use_kani
  for crate in "$@"; do
    verify_kani_crate "$crate"
  done
}

# Not in --list-steps: the nightly workflow runs it.
step_proof_mutants() {
  if [ -z "$(kani_crates)" ]; then
    echo "quality gate: no proof to mutate"
    count empty "no crate has a proof"
    return 0
  fi
  use_baukit_root
  use_kani
  counted python3 "$baukit_root/scripts/proof-mutants.py" --root backend
}

# mutants runs cargo-mutants on the branch diff when the estimate fits the budget and defers to the
# nightly workflow otherwise. Without a nightly timing it tests what the budget allows.
# BAUKIT_BASE_REVISION sets the base and BAUKIT_MUTANTS_BUDGET the budget in seconds. mutants-full is not in --list-steps: the nightly workflow runs it.
step_mutants() {
  use_base_revision
  counted python3 scripts/mutants.py diff --base "$base_revision" \
    ${BAUKIT_MUTANTS_BUDGET:+--budget "$BAUKIT_MUTANTS_BUDGET"}
}

step_mutants_full() {
  counted python3 scripts/mutants.py full ${BAUKIT_MUTANTS_SHARD:+--shard "$BAUKIT_MUTANTS_SHARD"}
}

step_contract_breaking() {
  counted python3 scripts/contract-breaking.py
}

step_migrations() {
  sh scripts/check-migrations-immutable.test.sh
  if [ "$has_git_history" = false ]; then
    echo "quality gate: migration immutability has no history to compare"
    count empty "the repository has no commit to compare with"
    return
  fi
  use_base_revision
  sh scripts/check-migrations-immutable.sh "$base_revision" HEAD
  count files migrations 'backend/migrations/*.sql'
}

step_openapi() {
  openapi_compatibility=$(manifest_value quality.openapi_compatibility off)
  case "$openapi_compatibility" in
    off) ;;
    report | enforce)
      if [ "$has_git_history" = true ]; then
        use_base_revision
        use_baukit_root
        set -- --base-revision "$base_revision" --current "$(manifest_value openapi.schema)"
        if [ -f docs/openapi-accepted-breaks.json ]; then
          set -- "$@" --accepted docs/openapi-accepted-breaks.json
        fi
        if [ "$openapi_compatibility" = enforce ]; then
          set -- "$@" --enforce
        fi
        counted python3 "$baukit_root/scripts/check-openapi-compatibility.py" "$@"
      else
        echo "quality gate: OpenAPI compatibility has no history to compare"
      fi
      ;;
    *)
      echo "quality gate: quality.openapi_compatibility must be off, report, or enforce" >&2
      exit 2
      ;;
  esac
  if [ "$has_git_history" = false ]; then
    consumer_snapshot=$(mktemp -d)
    temporary_paths="$temporary_paths $consumer_snapshot"
    manifest_value openapi.consumers | while IFS= read -r consumer; do
      test -f "$consumer" || {
        echo "quality gate: OpenAPI consumer is missing: $consumer" >&2
        exit 1
      }
      mkdir -p "$consumer_snapshot/$(dirname "$consumer")"
      cp "$consumer" "$consumer_snapshot/$consumer"
    done
  fi
  echo "quality gate: this step checks the clients against $(manifest_value openapi.schema)," \
    "and the backend test openapi_drift checks that file against the Rust code"
  sh scripts/openapi-client.sh
  manifest_value openapi.consumers | while IFS= read -r consumer; do
    if [ "$has_git_history" = true ]; then
      git ls-files --error-unmatch "$consumer" >/dev/null 2>&1 || {
        echo "quality gate: OpenAPI consumer is not committed: $consumer" >&2
        exit 1
      }
      git diff --exit-code -- "$consumer"
    else
      cmp "$consumer_snapshot/$consumer" "$consumer"
    fi
  done
  manifest_value openapi.consumers | count lines generated API clients
}

step_images() {
  if [ ! -f backend/Dockerfile ]; then
    echo "quality gate: no backend/Dockerfile"
    count checked 0 Dockerfiles
    return
  fi
  if [ "$has_git_history" = true ]; then
    use_base_revision
    # A full gate on the base itself has no change to look at, so it builds.
    if [ "$gate_mode" = affected ] || [ "$(git rev-parse "$base_revision^{commit}")" != "$(git rev-parse HEAD)" ]; then
      image_inputs=$(python3 scripts/backend-image-inputs.py --base "$base_revision")
      if [ -z "$image_inputs" ]; then
        echo "quality gate: no change of a file that can break the image build or its start since $base_revision"
        count checked 1 Dockerfiles against the base
        count skipped 1 image start, because no input changed
        return
      fi
      printf 'quality gate: the image changes through\n%s\n' "$image_inputs"
    fi
  fi
  start_test_postgres
  sh scripts/backend-image-smoke.sh "$test_postgres_container"
  count checked 1 Dockerfiles
}
{% if context.auth_oidc %}
step_keycloak_browser() { run_until_signal counted sh scripts/test-keycloak-theme-patches.sh; }
{% endif %}{% endif %}{% if context.web %}
step_spec_purposes() {
  python3 scripts/gate.py check-specs web/e2e/tests
  count files "Playwright specs" 'web/e2e/tests/*.spec.ts'
}

step_web_install() {
  corepack "$pnpm_package" --dir web install --frozen-lockfile
  if [ "${BAUKIT_PLAYWRIGHT_IMAGE:-0}" != 1 ]; then
    sh scripts/preflight.sh --playwright
  fi
  count uncounted "installs the dependencies"
}

step_web_build() {
  corepack "$pnpm_package" --dir web build
  count uncounted "type checks and bundles the app"
}

step_web_lint() {
  corepack "$pnpm_package" --dir web lint
  count files "TypeScript files" 'web/*.ts' 'web/*.tsx'
}

step_web_unit() {
  run_node_tests web-scripts corepack "$pnpm_package" --dir web run test:scripts
  vitest_report=$gate_log_dir/counts/vitest.xml
  rm -f "$vitest_report"
  if [ "$gate_mode" = affected ]; then
    web_deleted=$(deleted_since_base web)
    if [ -n "$web_deleted" ]; then
      corepack "$pnpm_package" --dir web exec vitest run \
        --reporter=default --reporter=junit --outputFile.junit="$vitest_report"
      count junit "$vitest_report"
      return
    fi
    corepack "$pnpm_package" --dir web exec vitest run --changed "$BAUKIT_GATE_BASE" --passWithNoTests \
      --reporter=default --reporter=junit --outputFile.junit="$vitest_report"
    count --or-empty "no unit test depends on the change" junit "$vitest_report"
    return
  fi
  corepack "$pnpm_package" --dir web run test:coverage \
    --reporter=default --reporter=junit --outputFile.junit="$vitest_report"
  count junit "$vitest_report"
}

step_web_service_worker() {
  if [ "$(manifest_value capabilities.pwa)" != "true" ]; then
    echo "quality gate: capabilities.pwa is false"
    count empty "capabilities.pwa is false"
    return
  fi
  corepack "$pnpm_package" --dir web run build:sw:check
  count checked 1 service workers
}

{% if context.web and context.auth_enabled and not context.auth_oidc %}step_web_bundle() {
  run_node_tests web-bundle corepack "$pnpm_package" --dir web exec node --test scripts/check-production-bundle.test.mjs
  corepack "$pnpm_package" --dir web run check:bundle
}

{% endif %}critical_paths() {
  manifest_value quality.critical_paths | while IFS= read -r critical_path; do
    [ -n "$critical_path" ] || continue
    case "$critical_path" in
      e2e/tests/*.spec.ts) ;;
      *) echo "quality gate: critical path must be an e2e/tests/*.spec.ts file: $critical_path" >&2; exit 2 ;;
    esac
    test -f "web/$critical_path" || { echo "quality gate: missing critical path web/$critical_path" >&2; exit 2; }
    echo "$critical_path"
  done
}

# Chromium aborts module requests when the host adds or removes a network, so the hermetic
# suites run in a namespace without a way out. BAUKIT_E2E_NETWORK_ISOLATION=0 opts out on hosts
# without unprivileged user namespaces; without it the helper exits 69 there.
run_on_loopback() {
  if [ "${BAUKIT_E2E_NETWORK_ISOLATION:-1}" = "0" ]; then
    "$@"
    return
  fi
  sh scripts/with-loopback-network.sh "$@"
}

# With BAUKIT_PLAYWRIGHT_IMAGE=1, as a remote host of `playwright-image = true` sets, the browsers
# run in the pinned Playwright image, whose network namespace has no way out either.
playwright_test() {
  if [ "${BAUKIT_PLAYWRIGHT_IMAGE:-0}" = 1 ]; then
    sh web/scripts/playwright-image.sh test "$@"
    return
  fi
  run_on_loopback corepack "$pnpm_package" --dir web exec playwright test "$@"
}

# With BAUKIT_GATE_SHARD=1/2 the step runs one of two shards. gate_remote.py sets it and adds up the
# tests of all shards.
run_playwright_shard() {
  shard_list=$gate_log_dir/counts/playwright-list.json
  PLAYWRIGHT_JSON_OUTPUT_FILE=$shard_list \
    corepack "$pnpm_package" --dir web exec playwright test "$@" --list --reporter=json
  playwright_test "$@" \
    --shard="$BAUKIT_GATE_SHARD" --pass-with-no-tests --reporter=line,html,json
  count playwright-shard "$shard_list" "$playwright_report"
}

webkit_critical_projects=webkit-desktop-critical,mobile-safari-critical

step_playwright() {
  covers_repeats=false
  narrowed=false
  set -- --config e2e/playwright.config.ts \
    --project=desktop-chromium --project=mobile-chrome \
    --project=webkit-desktop --project=mobile-safari
  if [ "$gate_mode" = affected ] && ! has_token web; then
    playwright_setup=$(changed_since_base ':(glob)web/e2e/*')
    [ -n "$playwright_setup" ] || narrowed=true
  fi
  if [ "$narrowed" = true ]; then
    grep=$(printf '%s\n' "${BAUKIT_GATE_TOKENS:-}" | tr -s ' ' '\n' | sed -n 's/^playwright:\(@.*\)$/\1/p' | paste -sd '|' -)
    if has_token web-e2e || [ -z "$grep" ]; then
      set -- "$@" --only-changed="$BAUKIT_GATE_BASE"
    else
      set -- "$@" --grep "$grep"
    fi
  else
    webkit_repeats=$(manifest_value quality.webkit_repeats)
    webkit_config=$(manifest_value quality.webkit_config "")
    critical=$(critical_paths)
    if [ "$webkit_repeats" -gt 0 ] && [ -n "$critical" ]; then
      if [ -z "$webkit_config" ] && [ "$webkit_repeats" -gt 1 ] && [ "${BAUKIT_PLAYWRIGHT_IMAGE:-0}" != 1 ]; then
        covers_repeats=true
        E2E_WEBKIT_REPEAT_EACH=$webkit_repeats
        E2E_WEBKIT_CRITICAL_PATHS=$(printf '%s\n' "$critical" | paste -sd ',' -)
        export E2E_WEBKIT_REPEAT_EACH E2E_WEBKIT_CRITICAL_PATHS
        for project in $(echo "$webkit_critical_projects" | tr ',' ' '); do
          set -- "$@" --project="$project"
        done
      else
        E2E_WEBKIT_SKIP=$(printf '%s\n' "$critical" | paste -sd ',' -)
        export E2E_WEBKIT_SKIP
      fi
    fi
  fi
  use_playwright_report playwright
  if [ -n "${BAUKIT_GATE_SHARD:-}" ]; then
    run_playwright_shard "$@"
  else
    playwright_test "$@" --reporter=line,html,json
  fi
  if [ "$narrowed" = true ]; then
    count --or-empty "no spec depends on the change" playwright "$playwright_report"
  else
    count playwright "$playwright_report"
  fi
  if [ -d web/e2e/screenshots ] && { [ "$narrowed" = false ] || has_token web-e2e; }; then
    case ${BAUKIT_GATE_SHARD:-1/1} in
      1/*) sh web/scripts/screenshots.sh ;;
    esac
  fi
  if [ "$covers_repeats" = true ]; then
    set --
    for critical_path in $critical; do
      set -- "$@" "$critical_path"
    done
    count playwright-covered "$playwright_report" "$webkit_critical_projects" "$@"
  fi
}

step_webkit_repeats() {
  critical=$(critical_paths)
  if [ -z "$critical" ]; then
    echo "quality gate: quality.critical_paths is empty"
    count untested "quality.critical_paths is empty"
    return
  fi
  webkit_config=$(manifest_value quality.webkit_config "")
  webkit_repeats=$(manifest_value quality.webkit_repeats)
  set --
  for critical_path in $critical; do
    set -- "$@" "$critical_path"
  done
  if [ -z "$webkit_config" ] && covered=$(python3 scripts/gate_counts.py find-covered \
    "$gate_log_dir/counts/playwright" "$webkit_repeats" "$webkit_critical_projects" "$@"); then
    echo "quality gate: playwright already ran the critical paths on WebKit, $covered tests with $webkit_repeats repeats"
    count empty "playwright ran them, $covered tests with $webkit_repeats repeats"
    count covered-by playwright
    return
  fi
  set -- "$@" --project=webkit-desktop --project=mobile-safari \
    --repeat-each "$webkit_repeats" --reporter=line,html,json
  use_playwright_report webkit-repeats
  if [ -n "$webkit_config" ]; then
    E2E_ALL_PURPOSES=1 corepack "$pnpm_package" --dir web exec playwright test "$@" \
      --config "$webkit_config"
    count playwright "$playwright_report"
    return
  fi
  E2E_ALL_PURPOSES=1
  export E2E_ALL_PURPOSES
  playwright_test "$@" --config e2e/playwright.config.ts
  count playwright "$playwright_report"
}
{% endif %}{% if context.mobile %}
# An install can delete files that a native build outside the gate needs. The lock is taken around the
# step, so a product's own step_mobile_install runs under it too.
take_native_build_lock() {
  mkdir -p mobile/.qa
  exec 8>>mobile/.qa/native-build.lock
  python3 mobile/scripts/qa/android-host-lock.py lock 8 mobile/.qa/native-build.lock 3600
}

step_mobile_install() {
  corepack "$pnpm_package" --dir mobile install --frozen-lockfile
  count uncounted "installs the dependencies"
}

step_mobile_typecheck() {
  corepack "$pnpm_package" --dir mobile typecheck
  count files "TypeScript files" 'mobile/*.ts' 'mobile/*.tsx'
}

step_mobile_lint() {
  corepack "$pnpm_package" --dir mobile lint
  count files "TypeScript files" 'mobile/*.ts' 'mobile/*.tsx'
}

step_maestro_lint() {
  bash mobile/scripts/qa/maestro-lint.sh
  count files "Maestro flows" 'mobile/.maestro*.yaml' 'mobile/.maestro*.yml' ':!*/config.y*ml'
}

# Prints the product's own Kotlin files. `expo prebuild` generates mobile/android.
kotlin_files() {
  git ls-files --cached --others --exclude-standard -- '*.kt' '*.kts' ':!mobile/android/'
}

step_native_lint() {
  kotlin_sources=$(kotlin_files)
  if [ -z "$kotlin_sources" ]; then
    echo "quality gate: no Kotlin sources outside mobile/android"
    count checked 0 Kotlin files
    return
  fi
  use_baukit_root
  native_tools=${BAUKIT_TOOLS_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/baukit/tools}
  BAUKIT_TOOLS_DIR=$native_tools "$baukit_root/scripts/install-deploy-tools.sh" --only ktlint,detekt
  native_status=0
  printf '%s\n' "$kotlin_sources" | tr '\n' '\0' \
    | xargs -0 "$native_tools/bin/ktlint" --relative || native_status=1
  java -jar "$native_tools/bin/detekt" --build-upon-default-config \
    --input "$(printf '%s\n' "$kotlin_sources" | paste -s -d , -)" || native_status=1
  printf '%s\n' "$kotlin_sources" | count lines Kotlin files
  return "$native_status"
}

step_expo_doctor() {
  # Expo API "expected" versions move with upstream releases and the release-age cooldown blocks following them.
  (cd mobile && EXPO_OFFLINE=1 corepack "$pnpm_package" dlx expo-doctor@1.20.5)
  count uncounted "expo-doctor prints its checks as text"
}

step_mobile_unit() {
  count tests mobile/scripts/qa/test_android.py
  run_node_tests mobile-scripts corepack "$pnpm_package" --dir mobile run test:scripts
  jest_report=$gate_log_dir/counts/jest.json
  rm -f "$jest_report"
  if [ "$gate_mode" = affected ]; then
    jest_setup=$(changed_since_base ':(glob)mobile/*' ':(glob)mobile/src/test/**' \
      ':(glob)mobile/**/__mocks__/**' ':(exclude,glob)mobile/*.md' \
      && deleted_since_base mobile)
    if [ -n "$jest_setup" ]; then
      corepack "$pnpm_package" --dir mobile exec jest \
        --maxWorkers="$workers" --json --outputFile="$jest_report"
      count jest "$jest_report"
      return
    fi
    corepack "$pnpm_package" --dir mobile exec jest --changedSince="$BAUKIT_GATE_BASE" \
      --maxWorkers="$workers" --passWithNoTests --json --outputFile="$jest_report"
    count --or-empty "no unit test depends on the change" jest "$jest_report"
    return
  fi
  corepack "$pnpm_package" --dir mobile run test:coverage --maxWorkers="$workers" \
    --json --outputFile="$jest_report"
  count jest "$jest_report"
}
{% if not context.web %}
step_mobile_service_worker() {
  if [ "$(manifest_value capabilities.pwa)" != "true" ]; then
    echo "quality gate: capabilities.pwa is false"
    count empty "capabilities.pwa is false"
    return
  fi
{% if context.pwa %}  corepack "$pnpm_package" --dir mobile exec expo export --platform web --max-workers "$workers"
  sh mobile/scripts/build-tracked-worker.sh corepack "$pnpm_package" --dir mobile run build:sw
{% endif %}  corepack "$pnpm_package" --dir mobile run build:sw:check
  count checked 1 service workers
}
{% endif %}
{% if context.mobile and context.auth_enabled and not context.auth_oidc %}step_mobile_bundle() {
  run_node_tests mobile-bundle corepack "$pnpm_package" --dir mobile exec node --test scripts/check-production-bundle.test.mjs
  corepack "$pnpm_package" --dir mobile run check:bundle
}

{% endif %}step_ios_check() {
  CI=1 corepack "$pnpm_package" --dir mobile exec expo prebuild --clean --platform ios --no-install
  CI=1 corepack "$pnpm_package" --dir mobile exec expo export --platform ios --output-dir dist/ios-check --max-workers "$workers"
  count uncounted "generates the iOS project and exports its bundle"
}

step_android_build() {
  bash mobile/scripts/qa/android-sdk.sh
  BAUKIT_QA_ASSEMBLE_DEBUG=1 BAUKIT_QA_GRADLE_WORKERS="$workers" bash mobile/scripts/qa/build-android.sh
  count uncounted "builds the app"
}

module_test_files() {
  git ls-files --cached --others --exclude-standard -- \
    'mobile/modules/*/android/src/test/*.kt' 'mobile/modules/*/android/src/test/*.java'
}

step_native_unit() {
  module_tests=$(module_test_files)
  if [ -z "$module_tests" ]; then
    echo "quality gate: no module under mobile/modules has Android unit tests"
    count empty "no module under mobile/modules has Android unit tests"
    return
  fi
  test_modules=$(printf '%s\n' "$module_tests" | sed 's|^mobile/||; s|/android/src/test/.*||' | sort -u)
  bash mobile/scripts/qa/android-sdk.sh
  for test_module in $test_modules; do
    rm -rf "mobile/$test_module/android/build/test-results/testDebugUnitTest"
  done
  BAUKIT_QA_UNIT_TEST_MODULES=$(printf '%s\n' "$test_modules" | paste -s -d ' ' -) \
    BAUKIT_QA_GRADLE_WORKERS="$workers" bash mobile/scripts/qa/build-android.sh
  for test_module in $test_modules; do
    count junit-of "tests of $test_module" \
      "mobile/$test_module/android/build/test-results/testDebugUnitTest"/*.xml
  done
}

step_android_boot() {
  BAUKIT_QA_HEADLESS=1 bash mobile/scripts/qa/android.sh boot
  count uncounted "boots the emulator"
}

step_android_stop() {
  bash mobile/scripts/qa/android.sh stop
  count uncounted "stops the emulator"
}

step_android_e2e() {
  status=0
  bash mobile/scripts/qa/android.sh serial || status=$?
  if [ "$status" -eq 0 ]; then
    bash mobile/scripts/qa/services.sh start || status=$?
  fi
  if [ "$status" -eq 0 ]; then
    BAUKIT_QA_SKIP_BUILD=1 bash mobile/scripts/qa/android.sh install || status=$?
  fi
  if [ "$status" -eq 0 ]; then
    counted env BAUKIT_QA_HEADLESS=1 bash mobile/scripts/qa/run-maestro.sh android || status=$?
  fi
  bash mobile/scripts/qa/android.sh stop || status=$?
  return "$status"
}
{% endif %}
{% if context.web or context.mobile %}
step_ts_format() {
  corepack "$pnpm_package" --dir {{ "web" if context.web else "mobile" }} exec baukit-format
  count files "TypeScript files" '*.ts' '*.tsx'
}

step_ts_unused() {
{% if context.web %}  corepack "$pnpm_package" --dir web exec knip --production --no-progress
{% endif %}{% if context.mobile %}  corepack "$pnpm_package" --dir mobile exec knip --production --no-progress
{% endif %}  count files "TypeScript files" '*.ts' '*.tsx'
}

step_ts_duplicates() {
  if ! git rev-parse --verify HEAD >/dev/null 2>&1; then
    echo "quality gate: ts-duplicates has no history to compare"
    count empty "the repository has no commit to compare with"
    return
  fi
  use_base_revision
  merge_base=$(git merge-base "$base_revision" HEAD)
  counted python3 scripts/new-clones.py "$merge_base" {{ "web" if context.web else "mobile" }}/node_modules/.bin/jscpd{% if context.web and context.mobile %} --skip-isolated "web|mobile"{% endif %}
}

step_lint_audit() {
  corepack "$pnpm_package" --dir {{ "web" if context.web else "mobile" }} exec baukit-lint-audit
  count files "TypeScript files" '*.ts' '*.tsx'
}

{% endif %}if [ -f scripts/quality-gate.local.sh ]; then
  # shellcheck source=/dev/null
  . ./scripts/quality-gate.local.sh
fi

uncached_step_note() {
  if [ -z "${BAUKIT_GATE_RUN_ID:-}" ] && [ -z "${CI:-}" ]; then
    echo "gate: --step $1 neither reads nor stores the result cache; sh scripts/quality-gate.sh --only $1 does" >&2
    python3 scripts/gate_main_branch.py
  fi
}

case "${1:-}" in
  --help | -h)
    print_usage
    ;;
  --list-steps)
    list_steps
    ;;
  --step)
    [ "$#" -eq 2 ] || usage
    step_function="step_$(printf %s "$2" | tr - _)"
    command -v "$step_function" >/dev/null 2>&1 || {
      echo "gate: unknown step $2; no $step_function in scripts/quality-gate.sh or scripts/quality-gate.local.sh" >&2
      exit 2
    }
    uncached_step_note "$2"
    BAUKIT_GATE_STEP=$2
    pnpm_config_verify_deps_before_run=error
    export BAUKIT_GATE_STEP pnpm_config_verify_deps_before_run
{% if context.mobile %}    [ "$2" != mobile-install ] || take_native_build_lock
{% endif %}    run_counted_step "$2"
    ;;
  "" | --affected | --tier | --only | --plan | --no-cache | --no-compiler-cache)
    exec python3 scripts/gate.py run --script "sh scripts/quality-gate.sh" --settings baukit.toml \
      --log-dir "${BAUKIT_GATE_LOG_DIR:-.quality-gate}"{% if context.backend %} --cargo-workspace backend/Cargo.toml{% endif %} "$@"
    ;;
{% if context.backend %}  # Holds the server of start_test_postgres for mutants.py: prints its URL and removes it when
  # stdin closes, which also happens when the caller is killed.
  --test-postgres)
    trap 'clean_up_and_exit 141' PIPE
    start_test_postgres
    printf '%s\n' "$BAUKIT_TEST_POSTGRES_SERVER_URL"
    cat >/dev/null
    ;;
{% endif %}  *)
    usage
    ;;
esac
