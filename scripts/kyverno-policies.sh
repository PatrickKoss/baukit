#!/bin/sh
# Evaluates the Kyverno policies offline before anything deploys.
#   test   kyverno test on the in-cluster and CI policy suites; a suite must expect a fail
#   apply  renders the platform and every baukit-app values profile, then kyverno apply with the
#          cluster policy set and the pod security chart policies, and the bundle checks in
#          deploy/platform/lint/ci-policies/bundle/ over each profile
#   all    both
# apply passes extra arguments to run_cluster_policies.py. With --rendered DIR it reuses that
# platform render instead of rendering one; validate.sh calls it so with --scope all.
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

run_tests() {
  python3 "$policy_lint/kyverno_suites.py" \
    "$repo_root/deploy/platform/kyverno-policies/tests" \
    "$repo_root/deploy/platform/lint/ci-policies/tests"
}

run_apply() {
  case " $* " in
    *" --rendered "*)
      python3 "$policy_lint/run_cluster_policies.py" "$@"
      return
      ;;
  esac
  work_dir=$(mktemp -d)
  trap 'rm -rf -- "$work_dir"' EXIT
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
