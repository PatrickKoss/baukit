#!/bin/sh
# Evaluates the Kyverno policies offline before anything deploys.
#   test   kyverno test on the in-cluster and CI policy suites; a suite must expect a fail
#   apply  renders the platform and every baukit-app values profile, then kyverno apply with the
#          cluster policy set and the pod security chart policies, and the bundle checks in
#          deploy/platform/lint/ci-policies/bundle/ over each profile
#   all    both
# apply passes extra arguments to run_cluster_policies.py. With --rendered DIR or
# BAUKIT_PLATFORM_RENDERED_DIR it reuses that platform render instead of rendering one;
# validate.sh calls it so with --scope all.
set -eu

repo_root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
policy_lint="$repo_root/deploy/platform/lint/ci-policies"
report_dir="$repo_root/.ci-gate"

usage() {
  echo "usage: scripts/kyverno-policies.sh test|apply|all [--rendered DIR] [run_cluster_policies.py options]" >&2
  exit 2
}

# shellcheck source=deploy/lib/tools.sh
. "$repo_root/deploy/lib/tools.sh"
baukit_use_tools "$repo_root" helm kyverno
PYTHONDONTWRITEBYTECODE=1
export PYTHONDONTWRITEBYTECODE

validate_rendered_dir() {
  if [ ! -d "$1" ] || [ -z "$(find "$1" -maxdepth 1 -type f -name '*.yaml' -print -quit)" ]; then
    printf 'ERROR: rendered platform directory is missing or empty: %s\n' "$1" >&2
    exit 2
  fi
}

run_tests() {
  python3 "$policy_lint/kyverno_suites.py" \
    "$repo_root/deploy/platform/kyverno-policies/tests" \
    "$repo_root/deploy/platform/lint/ci-policies/tests"
}

run_apply() {
  rendered_arg=""
  has_scope=0
  has_report=0
  has_policy_report=0
  expect_rendered=0
  for arg in "$@"; do
    if [ "$expect_rendered" -eq 1 ]; then
      rendered_arg=$arg
      expect_rendered=0
      continue
    fi
    case "$arg" in
      --rendered) expect_rendered=1 ;;
      --rendered=*) rendered_arg=${arg#--rendered=} ;;
      --scope | --scope=*) has_scope=1 ;;
      --report | --report=*) has_report=1 ;;
      --policy-report | --policy-report=*) has_policy_report=1 ;;
    esac
  done
  if [ "$expect_rendered" -eq 1 ]; then
    usage
  fi

  if [ -n "$rendered_arg" ]; then
    validate_rendered_dir "$rendered_arg"
    if [ "$has_scope" -eq 0 ] && [ "$has_report" -eq 0 ] && [ "$has_policy_report" -eq 0 ]; then
      python3 "$policy_lint/run_cluster_policies.py" "$@" --scope app \
        --report "$report_dir/kyverno-policies.txt" \
        --policy-report "$report_dir/kyverno-policy-report.json"
    else
      python3 "$policy_lint/run_cluster_policies.py" "$@"
    fi
    return
  fi

  if [ -n "${BAUKIT_PLATFORM_RENDERED_DIR:-}" ]; then
    validate_rendered_dir "$BAUKIT_PLATFORM_RENDERED_DIR"
    if [ "$has_scope" -eq 0 ] && [ "$has_report" -eq 0 ] && [ "$has_policy_report" -eq 0 ]; then
      python3 "$policy_lint/run_cluster_policies.py" --rendered "$BAUKIT_PLATFORM_RENDERED_DIR" \
        --scope app \
        --report "$report_dir/kyverno-policies.txt" \
        --policy-report "$report_dir/kyverno-policy-report.json" "$@"
    else
      python3 "$policy_lint/run_cluster_policies.py" --rendered "$BAUKIT_PLATFORM_RENDERED_DIR" "$@"
    fi
    return
  fi

  work_dir=$(mktemp -d)
  clean_up() {
    trap '' HUP INT TERM
    rm -rf -- "$work_dir"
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
  bash "$repo_root/deploy/platform/validate.sh" --render-to "$work_dir/rendered" >"$work_dir/render.log" 2>&1 || {
    cat "$work_dir/render.log" >&2
    echo "ERROR: the platform render failed" >&2
    return 1
  }
  python3 "$policy_lint/run_cluster_policies.py" --rendered "$work_dir/rendered" --scope app \
    --report "$report_dir/kyverno-policies.txt" \
    --policy-report "$report_dir/kyverno-policy-report.json" "$@"
}

[ "$#" -ge 1 ] || usage
mode=$1
shift
case $mode in
  test)
    [ "$#" -eq 0 ] || usage
    run_tests
    ;;
  apply)
    run_apply "$@"
    ;;
  all)
    status=0
    run_tests || status=1
    run_apply "$@" || status=1
    exit "$status"
    ;;
  *)
    usage
    ;;
esac
