#!/usr/bin/env bash
# Sourced by generated-fixture-gate.sh, which runs a flavor's backend, web and mobile checks as
# parallel branches. Each branch prints its lines live, prefixed with `[branch]`, and keeps them
# in <dir>/<branch>.log. A failing command prints the branch, the command and its call sites.
# wait_fixture_branches waits for every branch and fails when one failed. The caller's EXIT trap
# calls stop_fixture_branches, so INT and TERM end every branch before the caller cleans up.

declare -A fixture_branch_name_of=()
declare -A fixture_branch_started_at=()

report_fixture_branch_failure() {
    local status=$? frame
    echo "fixture branch $1: exit $status from \`$BASH_COMMAND\` at ${BASH_SOURCE[1]##*/}:${BASH_LINENO[0]}" >&2
    for ((frame = 1; frame < ${#FUNCNAME[@]} - 1; frame++)); do
        echo "fixture branch $1:   in ${FUNCNAME[frame]}, called at ${BASH_SOURCE[frame + 1]##*/}:${BASH_LINENO[frame]}" >&2
    done
}

# start_fixture_branch NAME FUNCTION LOG_DIR runs FUNCTION in the background as branch NAME. The
# function sees the caller's variables; this file's locals carry a branch_ prefix so they do not
# shadow them.
start_fixture_branch() {
    local branch_name=$1 branch_function=$2 branch_log="$3/$1.log"
    {
        (
            set -E
            trap 'report_fixture_branch_failure "$branch_name"' ERR
            "$branch_function"
        ) </dev/null 2>&1 | sed -u -e "s/^/[$branch_name] /" -e "w $branch_log"
    } &
    fixture_branch_name_of[$!]=$branch_name
    fixture_branch_started_at[$!]=$SECONDS
}

# Waits for every branch, prints how each one ended, and fails when any branch failed.
wait_fixture_branches() {
    local pid status branch failed=()
    while ((${#fixture_branch_name_of[@]})); do
        pid="" status=0
        wait -n -p pid "${!fixture_branch_name_of[@]}" 2>/dev/null || status=$?
        # Bash drops a job that ended together with the one the last wait -n returned from its
        # job table, so wait -n no longer knows it. wait PID still returns its saved status.
        if [[ -z "${pid:-}" ]]; then
            for pid in "${!fixture_branch_name_of[@]}"; do break; done
            status=0
            wait "$pid" || status=$?
        fi
        branch=${fixture_branch_name_of[$pid]}
        echo "Fixture branch $branch ended after $((SECONDS - fixture_branch_started_at[$pid])) s with exit $status"
        if ((status != 0)); then failed+=("$branch"); fi
        unset "fixture_branch_name_of[$pid]" "fixture_branch_started_at[$pid]"
    done
    if ((${#failed[@]})); then
        echo "fixture branches failed: ${failed[*]}" >&2
        return 1
    fi
}

fixture_process_tree() {
    local child
    echo "$1"
    for child in $(pgrep -P "$1"); do
        fixture_process_tree "$child"
    done
}

# Prints the pids that still run; a zombie has ended.
fixture_running_pids() {
    local pid stat
    for pid in "$@"; do
        read -r stat 2>/dev/null <"/proc/$pid/stat" || continue
        stat=${stat##*) }
        if [[ "${stat%% *}" != Z ]]; then echo "$pid"; fi
    done
}

# Sends TERM to every process of the running branches, waits until they ended, and sends KILL to
# what still runs after fixture_branch_stop_polls polls of 0.1 s.
fixture_branch_stop_polls=100
stop_fixture_branches() {
    local pid poll tree=() running=()
    ((${#fixture_branch_name_of[@]})) || return 0
    for pid in "${!fixture_branch_name_of[@]}"; do
        mapfile -t -O "${#tree[@]}" tree < <(fixture_process_tree "$pid")
    done
    kill -TERM "${tree[@]}" 2>/dev/null || true
    wait "${!fixture_branch_name_of[@]}" 2>/dev/null || true
    for ((poll = 0; poll < fixture_branch_stop_polls; poll++)); do
        mapfile -t running < <(fixture_running_pids "${tree[@]}")
        ((${#running[@]})) || break
        sleep 0.1
    done
    if ((${#running[@]})); then kill -KILL "${running[@]}" 2>/dev/null || true; fi
    fixture_branch_name_of=()
    fixture_branch_started_at=()
}
