#!/usr/bin/env bash
# Sourced by generated-fixture-gate.sh, which runs a flavor's backend, web and mobile checks as
# parallel branches. Each branch prints its lines live, prefixed with `[branch]`, and keeps them
# in <dir>/<branch>.log. A failing command prints the branch, the command and its call sites.
# wait_fixture_branches waits for every branch and fails when one failed. The caller's traps
# call stop_fixture_branches, so a stop signal ends every branch before the caller cleans up.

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

# Sends TERM to every process of the running branches except the sed that prefixes their lines,
# waits until they ended, and sends KILL to what still runs after fixture_branch_stop_polls polls
# of 0.1 s. The sed ends at end of file, so the cleanup of a branch can still write its output.
fixture_branch_stop_polls=100
stop_fixture_branches() {
    local pid poll tree=() stopped=() running=()
    ((${#fixture_branch_name_of[@]})) || return 0
    for pid in "${!fixture_branch_name_of[@]}"; do
        mapfile -t -O "${#tree[@]}" tree < <(fixture_process_tree "$pid")
        mapfile -t -O "${#stopped[@]}" stopped < <(
            fixture_process_tree "$pid" | grep -vxF -f <(pgrep -P "$pid" -x sed)
        )
    done
    kill -TERM "${stopped[@]}" 2>/dev/null || true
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

# check_fixture_format FIXTURE CLIENT checks the format of every file of a generated product with the
# baukit-format of its web or mobile client. baukit-format reads the files from a Git repository.
check_fixture_format() {
    local fixture_dir=$1 client=$2 status=0
    git -C "$fixture_dir" init --quiet
    git -C "$fixture_dir" add --all
    corepack pnpm --dir "$fixture_dir/$client" exec baukit-format || status=$?
    rm -rf "$fixture_dir/.git"
    return "$status"
}

# Installs node_modules for a generated web/mobile client, seeding from a per-lockfile
# copy-on-write snapshot (.generated-fixture/node-modules-seed/<hash>/) when available.
# Set BAUKIT_FIXTURE_NODE_MODULES_SEED=0 to bypass seeding.
install_fixture_node_modules() {
    local client_dir=$1 seed_root key seed_dir lock_file status_file rc=0 seeded=0
    if [[ "${BAUKIT_FIXTURE_NODE_MODULES_SEED:-1}" == 0 || ! -f "$client_dir/pnpm-lock.yaml" ]]; then
        corepack pnpm --dir "$client_dir" install --frozen-lockfile
        return
    fi
    seed_root=${BAUKIT_FIXTURE_SEED_DIR:-${fixture_repo_root:-$(pwd)}/.generated-fixture/node-modules-seed}
    key=$(
        {
            sha256sum <"$client_dir/pnpm-lock.yaml"
            sha256sum <"$client_dir/package.json"
            node -v
        } | sha256sum | cut -d' ' -f1
    )
    seed_dir="$seed_root/$key"
    lock_file="$seed_root/$key.lock"
    mkdir -p "$seed_root"
    status_file=$client_dir/.node-modules-seeded
    rm -f "$status_file"
    (
        flock 9
        if [[ -f "$seed_dir/.ready" && -d "$seed_dir/node_modules" ]]; then
            rm -rf "$client_dir/node_modules"
            if cp -a --reflink=auto "$seed_dir/node_modules" "$client_dir/node_modules"; then
                echo seeded >"$status_file"
                exit 0
            fi
            rm -rf "$client_dir/node_modules"
        fi
        corepack pnpm --dir "$client_dir" install --frozen-lockfile
        rm -rf "$seed_dir.tmp" "$seed_dir"
        mkdir -p "$seed_dir.tmp"
        if cp -a --reflink=auto "$client_dir/node_modules" "$seed_dir.tmp/node_modules"; then
            : >"$seed_dir.tmp/.ready"
            mv "$seed_dir.tmp" "$seed_dir"
        else
            rm -rf "$seed_dir.tmp"
        fi
    ) 9>"$lock_file" || rc=$?
    if [[ -f "$status_file" && "$(cat "$status_file")" == seeded ]]; then
        seeded=1
    fi
    rm -f "$status_file"
    if ((rc != 0)); then
        return "$rc"
    fi
    if ((seeded)); then
        if ! corepack pnpm --dir "$client_dir" install --offline --frozen-lockfile; then
            echo "Offline pnpm install from seed failed for $client_dir; falling back to online install" >&2
            corepack pnpm --dir "$client_dir" install --frozen-lockfile
        fi
    fi
}
