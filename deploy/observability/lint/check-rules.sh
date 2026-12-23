#!/usr/bin/env bash
# Usage: check-rules.sh <pack dir>...
# Runs promtool check rules, promtool test rules and pint on each observability pack. Every rule
# file must be loaded by one of the pack's tests/*.test.yml files.
set -euo pipefail

lint_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
repo_root=$(CDPATH='' cd -- "$lint_dir/../../.." && pwd)
# shellcheck source=deploy/lib/tools.sh
. "$repo_root/deploy/lib/tools.sh"
baukit_use_tools "$repo_root" promtool pint

if [ "$#" -eq 0 ]; then
    echo "usage: $0 <pack dir>..." >&2
    exit 2
fi

work_dir=$(mktemp -d)
pids=()
clean_up() {
    trap '' HUP INT TERM
    local running
    mapfile -t running < <(jobs -p)
    ((${#running[@]} == 0)) || {
        kill "${running[@]}" 2>/dev/null || true
        wait "${running[@]}" 2>/dev/null || true
    }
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

max_jobs=${BAUKIT_GATE_WORKERS:-$(nproc 2>/dev/null || echo 4)}
case "$max_jobs" in
    ''|*[!0-9]*|0) max_jobs=4 ;;
esac

wait_for_slot() {
    while [ "$(jobs -rp | wc -l)" -ge "$max_jobs" ]; do
        wait -n 2>/dev/null || true
    done
}

run_task() {
    local idx=$1
    shift
    wait_for_slot
    (
        rc=0
        trap 'kill $(jobs -p) 2>/dev/null; exit 143' HUP INT TERM
        "$@" >"$work_dir/task-$idx.out" 2>"$work_dir/task-$idx.err" &
        wait "$!" || rc=$?
        printf '%d\n' "$rc" >"$work_dir/task-$idx.rc"
    ) &
    pids+=("$!")
}

task_count=0
counts_out="$work_dir/counts"
: >"$counts_out"
setup_status=0

for raw_pack in "$@"; do
    pack=${raw_pack%/}
    if [ ! -d "$pack" ]; then
        echo "ERROR: $pack is not a directory" >&2
        setup_status=1
        continue
    fi
    mapfile -t rules < <(find "$pack/alerts" "$pack/recording-rules" -maxdepth 1 -type f \
        \( -name '*.yml' -o -name '*.yaml' \) 2>/dev/null | sort)
    mapfile -t tests < <(find "$pack/tests" -maxdepth 1 -type f -name '*.test.yml' 2>/dev/null | sort)

    if [ "${#rules[@]}" -eq 0 ]; then
        echo "$pack: no rule files"
        printf 'checked 0 rule files in %s\n' "$pack" >>"$counts_out"
        continue
    fi
    untested=0
    for rule in "${rules[@]}"; do
        if [ "${#tests[@]}" -eq 0 ] || ! grep -Fq -- "../${rule#"$pack"/}" "${tests[@]}"; then
            echo "ERROR: $rule is not loaded by any $pack/tests/*.test.yml" >&2
            untested=1
        fi
    done
    if [ "$untested" -ne 0 ]; then
        setup_status=1
        continue
    fi

    run_task "$task_count" promtool check rules "${rules[@]}"
    task_count=$((task_count + 1))
    run_task "$task_count" pint --no-color --config "$lint_dir/pint.hcl" --offline --log-level warn \
        lint --fail-on warning "${rules[@]}"
    task_count=$((task_count + 1))
    for test_file in "${tests[@]}"; do
        run_task "$task_count" promtool test rules "$test_file"
        task_count=$((task_count + 1))
    done
    printf 'checked %d rule files\nchecked %d rule tests\n' "${#rules[@]}" "${#tests[@]}" >>"$counts_out"
done

for pid in "${pids[@]:-}"; do
    [ -n "$pid" ] && wait "$pid" || true
done

status=$setup_status
for ((idx = 0; idx < task_count; idx++)); do
    [ ! -s "$work_dir/task-$idx.out" ] || cat "$work_dir/task-$idx.out"
    [ ! -s "$work_dir/task-$idx.err" ] || cat "$work_dir/task-$idx.err" >&2
    rc=$(cat "$work_dir/task-$idx.rc" 2>/dev/null || echo 1)
    [ "$rc" -eq 0 ] || status=1
done

if [ "$status" -eq 0 ] && [ -n "${BAUKIT_GATE_COUNTS:-}" ] && [ -s "$counts_out" ]; then
    cat "$counts_out" >>"$BAUKIT_GATE_COUNTS"
fi
clean_up_and_exit "$status"
