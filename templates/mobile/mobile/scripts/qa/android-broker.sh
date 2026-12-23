# shellcheck shell=bash
# Sourced by android-env.sh. With BAUKIT_QA_DEVICE_BROKER set to a pruefstand URL, the QA
# environment leases emulators from the broker instead of booting local AVDs. With
# BAUKIT_QA_DEVICE_PORT_FORWARD set to a kube context, the lease runs in the background with
# --port-forward and releases its leases when it gets SIGTERM. A watchdog sends the lease client
# SIGTERM when the owner exits, or when this script dies before the lease completed. When the broker
# has no free emulators in time, or a leased one does not get ready, and local AVDs are installed,
# the environment boots local emulators instead.

export ADB_LOCAL_TRANSPORT_MAX_PORT=5699
broker_leases="${state_dir:?}/android-leases"
broker_heartbeat_pid="${state_dir:?}/android-heartbeat.pid"
forward_pid="${state_dir:?}/android-forward.pid"
forward_output="${state_dir:?}/android-forward.out"
forward_log="${state_dir:?}/android-forward.log"
lease_watchdog_pid="${state_dir:?}/android-lease-watchdog.pid"
lease_pending="${state_dir:?}/android-lease.pending"
lease_output="${state_dir:?}/android-lease.out"
lease_client_pid=""
lease_stop_seconds=5
emulator_term_seconds=30
forward_poll_seconds=1
forward_watchdog_seconds=2
forward_release_seconds=60
pool_lock_seconds=60
snapshot_lock_seconds=1800
seconds_per_minute=60
seconds_per_hour=3600

local_fallback="${state_dir:?}/android-local"
session_file="${state_dir:?}/android-session"
session_pids="${state_dir:?}/android-session.pids"
given_owner="${BAUKIT_QA_DEVICE_OWNER_PID:-}"

# Leases and the host lock end with their owner. The gate and `make e2e-android` name one. Any other
# start gets a session that lives while its emulators are in use and then stops them.
start_session() {
  [[ -z "$given_owner" ]] || return 0
  mkdir -p "$state_dir"
  write_session_pids "command $$"
  (
    trap '' HUP
    close_inherited_fds
    printf '%s\n' "$BASHPID" >"$session_file"
    python3 "${root:?}/mobile/scripts/qa/android-session.py" "$session_file" "$session_pids" "$warm_pool_ttl" || exit 0
    echo "qa: nobody uses the Android emulators anymore; stopping them"
    exec bash "$root/mobile/scripts/qa/android-env.sh" stop
  ) </dev/null >"$state_dir/android-session.log" 2>&1 &
  export BAUKIT_QA_DEVICE_OWNER_PID="$!"
  printf '%s\n' "$!" >"$session_file"
}

write_session_pids() {
  printf '%s\n' "$@" >"$session_pids.$$"
  mv -f "$session_pids.$$" "$session_pids"
}

# Arguments: the processes in charge of the emulators. The session ends when none of them is left.
session_follows() {
  [[ -f "$session_file" ]] || return 0
  renew_session
  write_session_pids "$@"
}

# The session does not count as idle until this shell ends or hands over to `session_follows`.
session_follows_command() { session_follows "command $$"; }

renew_session() { [[ ! -f "$session_file" ]] || touch "$session_file"; }

end_session() { rm -f "$session_file" "$session_pids"; }

# Every signal trap cleans up itself: a second signal can end the shell inside an EXIT trap, and
# then nothing would finish the cleanup.
failure_cleanup=":"
clean_up_on_failure() {
  failure_cleanup="$1"
  trap 'end_with_cleanup "$?"' EXIT
  trap 'end_with_cleanup 129' HUP
  trap 'end_with_cleanup 130' INT
  trap 'end_with_cleanup 143' TERM
}

end_with_cleanup() {
  trap '' HUP INT TERM
  (($1 == 0)) || "$failure_cleanup" || true
  trap - EXIT
  exit "$1"
}

# Between hold_signals and release_signals a signal waits, so that no process starts without a
# record that the cleanup can find.
held_signal=""
hold_signals() {
  held_signal=""
  trap 'held_signal=129' HUP
  trap 'held_signal=130' INT
  trap 'held_signal=143' TERM
}

release_signals() {
  clean_up_on_failure "$failure_cleanup"
  [[ -z "$held_signal" ]] || end_with_cleanup "$held_signal"
}

broker_enabled() { [[ -n "${BAUKIT_QA_DEVICE_BROKER:-}" && ! -f "$local_fallback" ]]; }

local_emulators_installed() { [[ -n "${avd_home:-}" && -x "${emulator:-}" ]]; }

broker_cli() {
  PRUEFSTAND_URL="$BAUKIT_QA_DEVICE_BROKER" pruefstand "$@"
}

broker_lease_ids() {
  [[ -f "$broker_leases" ]] || return 0
  awk '{ print $2 }' "$broker_leases"
}

broker_port_forward() { [[ -n "${BAUKIT_QA_DEVICE_PORT_FORWARD:-}" ]]; }

host_lock() { python3 "${root:?}/mobile/scripts/qa/android-host-lock.py" "$@"; }

# Arguments: a command that runs while this shell holds the lock of the warm pool.
with_pool_lock() (
  exec {pool_lock}>>"${warm_pool_dir:?}/pool.lock"
  host_lock lock "$pool_lock" "$warm_pool_dir/pool.lock" "$pool_lock_seconds" </dev/null || exit
  "$@"
)

# Arguments: a pid file and the pid. The file keeps when the process started as well, because
# another program may have the pid by the time somebody reads it, above all after a reboot.
record_process() { printf '%s %s\n' "$2" "$(host_lock started "$2" || true)" >"$1"; }

# Prints the pid while the recorded process runs.
recorded_process() {
  local pid started
  read -r pid started 2>/dev/null <"$1" || return 1
  [[ -n "$started" && "$(host_lock started "$pid")" == "$started" ]] || return 1
  printf '%s\n' "$pid"
}

# Arguments: seconds. A signal to this shell also ends the process that sleeps for it.
interruptible_sleep() {
  local earlier="${!:-}"
  trap '[[ "${!:-}" == "$earlier" ]] || kill "$!" 2>/dev/null; exit 143' TERM
  sleep "$1" &
  wait "$!"
  trap - TERM
}

kill_pid_file() {
  local pid
  if pid="$(recorded_process "$1")"; then
    kill "$pid" 2>/dev/null || true
  fi
  rm -f "$1"
}

stop_broker_heartbeat() { kill_pid_file "$broker_heartbeat_pid"; }

process_alive() {
  local state
  state="$(ps -o stat= -p "$1" 2>/dev/null)" || return 1
  [[ "$state" != Z* ]]
}

# Arguments: a pid from a state file, which another program may have by now, and a regular
# expression for the AVD the emulator with that pid runs.
process_runs_avd() {
  [[ "$1" =~ ^[1-9][0-9]*$ ]] && process_alive "$1" || return 1
  [[ " $(ps -ww -o args= -p "$1") " =~ [[:space:]]-avd[[:space:]]$2[[:space:]] ]]
}

# Arguments: a serial, the pid of its emulator and the regular expression for the AVD, both proven
# with process_runs_avd. The serial alone proves nothing: another project's emulator may have it.
stop_emulator_process() {
  local device="$1" pid="$2" avd="$3" name status=0
  if process_runs_avd "$pid" "${avd}[[:space:]]+-ports?[[:space:]]${device#emulator-}(,[0-9]+)?" &&
    name="$(adb_bounded -s "$device" emu avd name | tr -d '\r' | sed -n '1p')" && [[ "$name" =~ ^$avd$ ]] &&
    adb_bounded -s "$device" emu kill >/dev/null; then
    await_emulator_stop "$device" "$pid" || status=$?
  fi
  process_runs_avd "$pid" "$avd" || return "$status"
  echo "qa: adb did not stop $device; stopping its emulator process $pid"
  end_emulator_process "$pid" "$avd" || true
  await_emulator_stop "$device" "$pid"
}

# Arguments: a pid and the regular expression for its AVD, proven with process_runs_avd.
end_emulator_process() {
  kill -TERM "$1" 2>/dev/null || true
  if ! await_process_exit "$1" "$emulator_term_seconds" && process_runs_avd "$1" "$2"; then
    kill -KILL "$1" 2>/dev/null || true
    await_process_exit "$1" "$emulator_term_seconds"
  fi
}

# Arguments: a pid file and the pid of the emulator that this shell just started. Nobody finds an
# emulator without its pid file, so it ends when the file cannot be written.
record_emulator() {
  printf '%s\n' "$2" >"$1" && return 0
  echo "qa: cannot write $1, so the emulator process $2 ends again" >&2
  rm -f "$1"
  end_emulator_process "$2" '[^[:space:]]+' || echo "qa: the emulator process $2 does not end" >&2
  return 1
}

record_loaded_snapshot() {
  printf '%s\n' "$2" >"${1%.pid}.snapshot"
}

# Arguments: the ready mark of a snapshot and why it is gone. The keeper of the host lock may drop a
# snapshot long before the next start, which then says why it boots cold.
drop_snapshot() {
  echo "qa: $2; the next boot is cold and saves a new snapshot" >&2
  printf '%s\n' "$2" >"${1%.ready}.dropped" || true
  rm -f "$1"
}

explain_cold_boot() {
  local reason
  reason="$(cat "${1%.ready}.dropped" 2>/dev/null)" ||
    reason="there is no snapshot $(basename "$1" .ready), as on the first start or after a change of the emulator settings"
  echo "qa: booting cold, because $reason"
}

mark_snapshot_ready() {
  rm -f "${1%/*}"/baukit-clean-*.dropped
  touch "$1"
}

# Arguments: the pid file and the log of an emulator that booted. An emulator that refuses its
# snapshot boots from scratch and only says so in its log.
drop_refused_snapshot() {
  local record="${1%.pid}.snapshot" ready name reason
  [[ -f "$record" ]] || return 0
  ready="$(<"$record")" || return "$?"
  name="$(basename "$ready" .ready)"
  grep -Fq "Failed to load snapshot '$name'" "$2" || return 0
  reason="$(sed -n 's/.*starting from scratch\. Reason: //p' "$2" | sed -n '1p')"
  echo "qa: the emulator refused snapshot $name (${reason:-no reason given}) and booted from scratch; saving a new one" >&2
  rm -f "$ready" "$record" "${ready%.ready}.dropped"
}

drop_snapshot_of_dead_emulator() {
  local record="${1%.pid}.snapshot" ready
  if [[ -f "$1" && -f "$record" ]]; then
    ready="$(<"$record")" || return "$?"
    if [[ -f "$ready" ]]; then
      drop_snapshot "$ready" "the emulator with snapshot $(basename "$ready" .ready) ended by itself" || return "$?"
    fi
  fi
  rm -f "$record"
}

# An emulator whose pid file is gone keeps its AVD busy. This run owns the slots that it claimed.
end_unrecorded_pool_emulators() {
  local pid avd slot
  while read -r pid avd; do
    [[ "$avd" =~ ^baukit-pool-([0-9]+)- ]] || continue
    slot="${BASH_REMATCH[1]}"
    [[ "$(warm_pool_slot_pid "$slot")" != "$pid" ]] || continue
    if ! grep -q "^$slot " "$warm_pool_leases"; then
      echo "qa: process $pid runs $avd of $warm_pool_dir, but no pid file names it" >&2
      continue
    fi
    echo "qa: ending process $pid, because it runs $avd of $warm_pool_dir and no pid file names it" >&2
    end_emulator_process "$pid" "$avd" || return "$?"
  done < <(host_lock emulators "$warm_pool_dir")
}

await_emulator_stop() {
  python3 "${root:?}/mobile/scripts/qa/android-adb.py" --wait-for-stop "${adb:?}" "$1" "$2"
}

report_emulator_exit() {
  local device="$1" pid="$2" log="$3" status=0
  process_alive "$pid" && return 0
  wait "$pid" 2>/dev/null || status=$?
  ((status <= 128)) || status="$status (SIG$(kill -l "$status" 2>/dev/null || echo unknown))"
  echo "qa: emulator for $device exited with status $status; the end of $log:" >&2
  tail -n 40 "$log" >&2
}

require_free_emulator_ports() {
  python3 "${root:?}/mobile/scripts/qa/android-adb.py" --require-free-ports "$1" "$2"
}

duration_seconds() {
  [[ "$1" =~ ^([0-9]+)([smh]?)$ ]] || { echo "qa: cannot read the duration $1" >&2; return 2; }
  local count="${BASH_REMATCH[1]}"
  case "${BASH_REMATCH[2]}" in
    m) echo $((count * seconds_per_minute)) ;;
    h) echo $((count * seconds_per_hour)) ;;
    *) echo "$count" ;;
  esac
}

await_process_exit() {
  local deadline=$((SECONDS + ${2:-$forward_release_seconds}))
  while process_alive "$1"; do
    ((SECONDS < deadline)) || return 1
    sleep "$forward_poll_seconds"
  done
}

stop_forwarding_lease() {
  local pid
  [[ -f "$forward_pid" ]] || return 0
  if ! pid="$(recorded_process "$forward_pid")"; then
    echo "qa: the forwarding pruefstand lease had already exited; its leases are released or expire after their TTL"
  else
    kill -TERM "$pid" 2>/dev/null || true
    await_process_exit "$pid" || {
      echo "qa: the forwarding pruefstand lease $pid did not exit within ${forward_release_seconds}s; the broker reclaims its leases after their TTL" >&2
      return 1
    }
    echo "qa: the forwarding pruefstand lease released its devices"
  fi
  rm -f "$forward_pid"
}

release_by_broker() {
  local -a ids
  mapfile -t ids < <(broker_lease_ids)
  [[ -n "${ids[*]}" ]] || return 0
  broker_cli release "${ids[@]}" || {
    echo "qa: could not release device leases ${ids[*]}; the broker reclaims them after their TTL" >&2
    return 1
  }
  echo "qa: released device leases ${ids[*]}"
}

release_leased_devices() {
  stop_broker_heartbeat
  rm -f "$lease_pending"
  if [[ -f "$broker_leases" ]]; then
    local serial
    while read -r serial _; do
      adb_bounded disconnect "$serial" >/dev/null 2>&1 || true
    done <"$broker_leases"
  fi
  if [[ -f "$forward_pid" ]]; then
    stop_forwarding_lease || return "$?"
  elif [[ -f "$broker_leases" ]]; then
    release_by_broker || return "$?"
  fi
  kill_pid_file "$lease_watchdog_pid"
  rm -f "$broker_leases"
}

record_leases() {
  local line serial id
  : >"$broker_leases"
  while read -r line; do
    serial="$(sed -n 's/.*ANDROID_SERIAL=\([^ ]*\).*/\1/p' <<<"$line")"
    id="$(sed -n 's/.*LEASE_ID=\([^ ]*\).*/\1/p' <<<"$line")"
    [[ -n "$serial" && -n "$id" ]] || continue
    printf '%s %s\n' "$serial" "$id" >>"$broker_leases"
  done <"$1"
}

start_lease_client() {
  : >"$lease_output"
  hold_signals
  (
    close_inherited_fds
    PRUEFSTAND_URL="$BAUKIT_QA_DEVICE_BROKER" exec pruefstand lease "$@"
  ) </dev/null >"$lease_output" &
  lease_client_pid="$!"
  release_signals
}

await_lease_client() {
  local status=0
  wait "$lease_client_pid" || status=$?
  record_leases "$lease_output"
  lease_client_pid=""
  kill_pid_file "$lease_watchdog_pid"
  return "$status"
}

stop_lease_client() {
  [[ -n "$lease_client_pid" ]] || return 0
  if process_alive "$lease_client_pid"; then
    kill -TERM "$lease_client_pid" 2>/dev/null || true
    await_process_exit "$lease_client_pid" "$lease_stop_seconds" || kill -KILL "$lease_client_pid" 2>/dev/null || true
  fi
  wait "$lease_client_pid" 2>/dev/null || true
  lease_client_pid=""
  record_leases "$lease_output"
  kill_pid_file "$lease_watchdog_pid"
}

release_leases_after_failure() {
  stop_lease_client || true
  release_leased_devices || true
  end_session
  rm -f "$state_dir/android-serial"
}

start_broker_heartbeat() {
  local owner="${BAUKIT_QA_DEVICE_OWNER_PID:?}" interval="${BAUKIT_QA_DEVICE_HEARTBEAT_SECONDS:-60}"
  local -a ids
  [[ "$interval" =~ ^[1-9][0-9]*$ ]] || { echo "qa: BAUKIT_QA_DEVICE_HEARTBEAT_SECONDS must be a positive integer" >&2; return 2; }
  mapfile -t ids < <(broker_lease_ids)
  hold_signals
  (
    close_inherited_fds
    while kill -0 "$owner" 2>/dev/null; do
      interruptible_sleep "$interval"
      broker_cli heartbeat "${ids[@]}" >/dev/null || exit
    done
  ) </dev/null >>"$state_dir/android-heartbeat.log" 2>&1 &
  record_process "$broker_heartbeat_pid" "$!"
  release_signals
}

died_before_the_lease_completed() {
  [[ -f "$lease_pending" ]] && ! process_alive "$1" && [[ -f "$lease_pending" ]]
}

start_lease_watchdog() {
  local owner="${BAUKIT_QA_DEVICE_OWNER_PID:?}" lease="$1" script="${BAUKIT_QA_DEVICE_LEASE_SCRIPT_PID:-$$}"
  : >"$lease_pending"
  hold_signals
  (
    close_inherited_fds
    while kill -0 "$lease" 2>/dev/null; do
      if ! kill -0 "$owner" 2>/dev/null || died_before_the_lease_completed "$script"; then
        kill -TERM "$lease" 2>/dev/null
        exit
      fi
      interruptible_sleep "$forward_watchdog_seconds"
    done
  ) </dev/null >>"$state_dir/android-heartbeat.log" 2>&1 &
  record_process "$lease_watchdog_pid" "$!"
  release_signals
}

# A lease through a port-forward ends with its client, and its device is gone from then on.
forwarding_lease_pid() { [[ ! -f "$forward_pid" ]] || cut -d ' ' -f 1 "$forward_pid"; }

start_forwarding_lease() {
  : >"$forward_output"
  hold_signals
  (
    close_inherited_fds
    PRUEFSTAND_URL="$BAUKIT_QA_DEVICE_BROKER" exec pruefstand lease "$@" --port-forward "$BAUKIT_QA_DEVICE_PORT_FORWARD"
  ) </dev/null >"$forward_output" 2>"$forward_log" &
  record_process "$forward_pid" "$!"
  release_signals
}

forwarded_serial_count() { grep -c 'ANDROID_SERIAL=' "$forward_output" || true; }

await_forwarded_serials() {
  local pid status=0 limit start="${BAUKIT_QA_DEVICE_PORT_FORWARD_START_SECONDS:-120}"
  read -r pid _ <"$forward_pid"
  limit="$(duration_seconds "${BAUKIT_QA_DEVICE_LEASE_WAIT:-10m}")" || exit
  local deadline=$((SECONDS + limit + start))
  while (($(forwarded_serial_count) < ${emulator_count:?})); do
    if ! process_alive "$pid"; then
      wait "$pid" || status=$?
      rm -f "$forward_pid"
      cat "$forward_log" >&2
      return "$status"
    fi
    if ((SECONDS >= deadline)); then
      echo "qa: pruefstand lease --port-forward printed no $emulator_count serials within ${limit}s plus ${start}s" >&2
      return 1
    fi
    sleep "$forward_poll_seconds"
  done
}

lease_none_free=3
# The host of a device got busy between the offer and the lease. For the gate the same status of
# this script asks for the host lock, so it leaves as `lease_none_free`.
lease_host_busy=75
lease_devices() {
  local status=0 leased=0
  local -a extra flags
  read -ra extra <<<"${BAUKIT_QA_DEVICE_BROKER_ARGS:-}"
  mkdir -p "$state_dir"
  clean_up_on_failure release_leases_after_failure
  flags=(
    --api "${BAUKIT_QA_ANDROID_API_LEVEL:-36}"
    --count "${emulator_count:?}"
    --ttl "${BAUKIT_QA_DEVICE_LEASE_TTL:-30m}"
    --wait "${BAUKIT_QA_DEVICE_LEASE_WAIT:-10m}"
    "${extra[@]}"
  )
  if broker_port_forward; then
    start_forwarding_lease "${flags[@]}"
    start_lease_watchdog "$(cut -d ' ' -f 1 "$forward_pid")"
    await_forwarded_serials || status=$?
  else
    start_lease_client "${flags[@]}"
    start_lease_watchdog "$lease_client_pid"
    await_lease_client || status=$?
  fi
  if ((status == lease_none_free || status == lease_host_busy)); then
    if ((status == lease_none_free)); then
      echo "qa: the device broker had no $emulator_count free emulators within ${BAUKIT_QA_DEVICE_LEASE_WAIT:-10m} (pruefstand lease ended with status $status)" >&2
    else
      echo "qa: the host of an offered emulator got busy before the lease (pruefstand lease ended with status $status)" >&2
    fi
    broker_port_forward && echo "qa: BAUKIT_QA_DEVICE_PORT_FORWARD=$BAUKIT_QA_DEVICE_PORT_FORWARD leased through kubectl port-forward" >&2
    exit "$lease_none_free"
  fi
  ((status == 0)) || { echo "qa: pruefstand lease failed with status $status" >&2; exit "$status"; }
  if broker_port_forward; then
    record_leases "$forward_output"
  fi
  serials=()
  while read -r serial _; do
    serials+=("$serial")
    leased=$((leased + 1))
  done <"$broker_leases"
  ((leased == emulator_count)) || {
    echo "qa: pruefstand lease returned $leased devices, expected $emulator_count" >&2
    exit 1
  }
  serial="${serials[0]}"
  printf '%s\n' "${serials[@]}" >"$state_dir/android-serial"
  echo "qa: leased ${serials[*]} from the device broker"
  broker_port_forward || start_broker_heartbeat || exit
  for serial in "${serials[@]}"; do
    adb_checked connect "$serial" || exit
    await_emulator "$serial"
  done
  rm -f "$lease_pending"
}

emulator_host_lock="${XDG_CACHE_HOME:-$HOME/.cache}/baukit/android-emulators.lock"
needs_host_lock_exit=75
emulator_host_lock_wait="${BAUKIT_QA_ANDROID_HOST_LOCK_WAIT_SECONDS:-3600}"
[[ "$emulator_host_lock_wait" =~ ^[0-9]+$ ]] || {
  echo "qa: BAUKIT_QA_ANDROID_HOST_LOCK_WAIT_SECONDS must be a non-negative integer" >&2
  exit 2
}

lock_holder_runs_this_stop() {
  [[ "${BAUKIT_GATE_ANDROID_HOST_LOCK:-}" =~ ^(held|fallback)$ ]]
}

release_emulator_host() {
  lock_holder_runs_this_stop || host_lock release "$emulator_host_lock" "$state_dir" || return "$?"
  end_session
}

# Inside the gate, the gate takes the host lock before its per-step locks. A step that waited for it
# in here would hold those locks against the gate that has it. BAUKIT_GATE_ANDROID_HOST_LOCK is
# `held`, `fallback` when the broker failed and the gate took the lock then, or the file this
# writes to ask for that.
acquire_emulator_host() {
  case "${BAUKIT_GATE_ANDROID_HOST_LOCK:-}" in
    held | fallback) return 0 ;;
    /*)
      echo "qa: the gate has to take the emulator host lock first" >&2
      : >"$BAUKIT_GATE_ANDROID_HOST_LOCK"
      exit "$needs_host_lock_exit"
      ;;
  esac
  clean_up_on_failure release_emulator_host
  host_lock acquire "$emulator_host_lock" "${BAUKIT_QA_DEVICE_OWNER_PID:?}" "$state_dir" \
    "$emulator_host_lock_wait" "$root/mobile/scripts/qa" || exit 1
}

warm_pool_leases="${state_dir:?}/android-pool-leases"
warm_pool_dir="${BAUKIT_QA_ANDROID_POOL_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/baukit/android-pool}"
warm_pool_size="${BAUKIT_QA_ANDROID_POOL_SIZE:-2}"
warm_pool_base_port="${BAUKIT_QA_ANDROID_POOL_BASE_PORT:-}"
warm_pool_ttl="${BAUKIT_QA_ANDROID_POOL_LEASE_TTL_SECONDS:-3600}"
warm_pool_wait="${BAUKIT_QA_ANDROID_POOL_WAIT_SECONDS:-300}"
warm_pool_idle_ttl="${BAUKIT_QA_ANDROID_POOL_IDLE_TTL_SECONDS:-600}"
warm_pool_mode="${BAUKIT_QA_ANDROID_WARM_POOL:-}"
warm_pool_fingerprint=""

validate_warm_pool_settings() {
  if [[ -z "$warm_pool_mode" ]]; then
    case "${CI:-}" in
      1 | true | TRUE) warm_pool_mode=0 ;;
      *) warm_pool_mode=1 ;;
    esac
  else
    case "$warm_pool_mode" in
      1 | true | TRUE) warm_pool_mode=1 ;;
      0 | false | FALSE) warm_pool_mode=0 ;;
      *) echo "qa: BAUKIT_QA_ANDROID_WARM_POOL must be 0, 1, true, or false" >&2; exit 2 ;;
    esac
  fi
  [[ "$warm_pool_size" =~ ^[1-9][0-9]*$ ]] || {
    echo "qa: BAUKIT_QA_ANDROID_POOL_SIZE must be a positive integer" >&2
    exit 2
  }
  [[ "$warm_pool_base_port" =~ ^[0-9]*$ ]] || {
    echo "qa: BAUKIT_QA_ANDROID_POOL_BASE_PORT must be a number" >&2
    exit 2
  }
  [[ "$warm_pool_ttl" =~ ^[1-9][0-9]*$ ]] || {
    echo "qa: BAUKIT_QA_ANDROID_POOL_LEASE_TTL_SECONDS must be a positive integer" >&2
    exit 2
  }
  [[ "$warm_pool_wait" =~ ^[0-9]+$ ]] || {
    echo "qa: BAUKIT_QA_ANDROID_POOL_WAIT_SECONDS must be a non-negative integer" >&2
    exit 2
  }
  [[ "$warm_pool_idle_ttl" =~ ^[0-9]+$ ]] || {
    echo "qa: BAUKIT_QA_ANDROID_POOL_IDLE_TTL_SECONDS must be a non-negative integer" >&2
    exit 2
  }
}

warm_pool_enabled() {
  ! broker_enabled && [[ "$warm_pool_mode" == 1 ]]
}

warm_pool_active() {
  [[ -s "$warm_pool_leases" ]]
}

warm_pool_slot_port() {
  cat "$warm_pool_dir/slot-$1.port"
}

warm_pool_env_fingerprint() {
  local base_config="${avd_home:?}/${avd_name:?}.avd/config.ini"
  python3 - "$base_config" "${BAUKIT_QA_ANDROID_API_LEVEL:-}" \
    "${BAUKIT_QA_ANDROID_IMAGE_TAG:-}" "${BAUKIT_QA_ANDROID_ARCHITECTURE:-}" \
    "${android_wifi:-0}" <<'PYFP'
import hashlib
import re
import sys
from pathlib import Path

config_path = Path(sys.argv[1])
api_override, tag_override, arch_override, wifi = sys.argv[2:6]
config_bytes = config_path.read_bytes() if config_path.is_file() else b""
config_hash = hashlib.sha256(config_bytes).hexdigest()
sysdir = ""
for line in config_bytes.decode("utf-8", errors="replace").splitlines():
    key, sep, value = line.partition("=")
    if sep and key.strip() == "image.sysdir.1":
        sysdir = value.strip().strip("/")
        break
match = re.match(r"system-images/android-([^/]+)/([^/]+)/([^/]+)$", sysdir)
api_level = api_override or (match.group(1) if match else "36")
image_tag = tag_override or (match.group(2) if match else "google_apis")
arch = arch_override or (match.group(3) if match else "x86_64")
raw = f"api={api_level}\0tag={image_tag}\0arch={arch}\0cfg={config_hash}\0wifi={wifi}"
print(hashlib.sha256(raw.encode()).hexdigest()[:12])
PYFP
}

warm_pool_slot_avd() {
  echo "baukit-pool-$1-${warm_pool_fingerprint:?}"
}

warm_pool_uses_chrome() {
  declare -F warm_chrome >/dev/null 2>&1 && echo 1 || echo 0
}

warm_pool_slot_meta_matches() {
  local meta="$warm_pool_dir/slot-$1.meta" expected
  [[ -f "$meta" ]] || return 1
  expected="$(warm_pool_slot_meta "$1")" || exit 1
  [[ "$(<"$meta")" == "$expected" ]]
}

warm_pool_slot_meta() {
  local snapshot
  snapshot="$(warm_pool_snapshot_name "$1")" || return "$?"
  printf 'fingerprint=%s\nwifi=%s\navd=%s\nsnapshot=%s\n' \
    "$warm_pool_fingerprint" "${android_wifi:-0}" "$(warm_pool_slot_avd "$1")" "$snapshot"
}

warm_pool_write_slot_meta() {
  local slot="$1" tmp="$warm_pool_dir/.slot-$1.meta.$$.tmp"
  warm_pool_slot_meta "$slot" >"$tmp"
  mv -f "$tmp" "$warm_pool_dir/slot-$slot.meta"
}

warm_pool_slot_pid() {
  local pid_file="$warm_pool_dir/slot-$1.pid"
  [[ -f "$pid_file" ]] && cat "$pid_file"
  return 0
}

warm_pool_emulator_pids() {
  local slot
  while read -r slot _; do
    warm_pool_slot_pid "$slot"
  done <"$warm_pool_leases"
}

warm_pool_reap_idle_slots() {
  ((warm_pool_idle_ttl > 0)) || return 0
  [[ -d "$warm_pool_dir" ]] || return 0
  local slot serial
  while read -r slot serial; do
    [[ -n "$slot" && -n "$serial" ]] || continue
    echo "qa: stopping idle warm pool emulator $serial (slot $slot) after ${warm_pool_idle_ttl}s idle"
    warm_pool_stop_slot_emulator "$slot" "$serial" || continue
    rm -f "$warm_pool_dir/slot-$slot.idle" "$warm_pool_dir/slot-$slot.meta"
  done < <(
    with_pool_lock python3 - "$warm_pool_dir" "$warm_pool_size" "$warm_pool_idle_ttl" <<'PYIDLE'
import sys
import time
from pathlib import Path

pool_dir = Path(sys.argv[1])
pool_size = int(sys.argv[2])
idle_ttl = int(sys.argv[3])
now = time.time()
for slot in range(pool_size):
    if (pool_dir / f"slot-{slot}.lease").exists():
        continue
    idle_path = pool_dir / f"slot-{slot}.idle"
    if not idle_path.is_file():
        continue
    try:
        released_at = float(idle_path.read_text(encoding="utf-8").strip())
    except (OSError, ValueError):
        idle_path.unlink(missing_ok=True)
        continue
    if now - released_at >= idle_ttl:
        port_path = pool_dir / f"slot-{slot}.port"
        port = port_path.read_text(encoding="utf-8").strip() if port_path.is_file() else ""
        print(f"{slot} emulator-{port or 'unknown'}")
PYIDLE
  )
}

warm_pool_schedule_idle_reaper() {
  local slot="$1" serial="$2" released_at="$3" reaper_pid_file="$warm_pool_dir/slot-$1.reaper.pid"
  local lock_name="$warm_pool_dir/slot-$slot"
  ((warm_pool_idle_ttl > 0)) || return 0
  kill_pid_file "$reaper_pid_file"
  (
    close_inherited_fds
    interruptible_sleep "$warm_pool_idle_ttl"
    [[ -d "$warm_pool_dir" ]] || exit 0
    host_lock acquire "$emulator_host_lock" "$BASHPID" "$lock_name" inf || exit
    should_reap="$(
      with_pool_lock python3 - "$warm_pool_dir" "$slot" "$released_at" "$warm_pool_idle_ttl" <<'PYCHECK'
import sys
import time
from pathlib import Path

pool_dir = Path(sys.argv[1])
slot = sys.argv[2]
expected_released = float(sys.argv[3])
idle_ttl = float(sys.argv[4])
lease_path = pool_dir / f"slot-{slot}.lease"
idle_path = pool_dir / f"slot-{slot}.idle"
if lease_path.exists() or not idle_path.is_file():
    raise SystemExit(0)
try:
    recorded = float(idle_path.read_text(encoding="utf-8").strip())
except (OSError, ValueError):
    raise SystemExit(0)
if recorded == expected_released and time.time() - recorded >= idle_ttl:
    print("REAP")
PYCHECK
    )"
    if [[ "$should_reap" == REAP ]] && warm_pool_stop_slot_emulator "$slot" "$serial"; then
      rm -f "$warm_pool_dir/slot-$slot.idle" "$warm_pool_dir/slot-$slot.meta" "$reaper_pid_file"
    fi
    host_lock release "$emulator_host_lock" "$lock_name"
  ) </dev/null >/dev/null 2>&1 &
  record_process "$reaper_pid_file" "$!"
}

warm_pool_claim_slots() {
  local requested="$1" owner_pid="${BAUKIT_QA_DEVICE_OWNER_PID:?}"
  local poll="${BAUKIT_QA_ANDROID_POOL_POLL_SECONDS:-${BAUKIT_QA_POLL_SECONDS:-2}}"
  local uses_chrome
  uses_chrome="$(warm_pool_uses_chrome)"
  mkdir -p "$warm_pool_dir"
  python3 - "$warm_pool_dir" "$warm_pool_size" "$warm_pool_base_port" "$requested" \
    "$owner_pid" "$warm_pool_ttl" "$warm_pool_wait" "$poll" "${qa_app_id:?}" "$state_dir" \
    "$warm_pool_fingerprint" "$uses_chrome" "${root:?}/mobile/scripts/qa" \
    "$pool_lock_seconds" <<'PYPOOL'
import os
import subprocess
import sys
import time
from pathlib import Path

pool_dir = Path(sys.argv[1])
pool_size = int(sys.argv[2])
base_port = int(sys.argv[3]) if sys.argv[3] else None
requested = int(sys.argv[4])
owner_pid = int(sys.argv[5])
ttl = int(sys.argv[6])
wait_seconds = float(sys.argv[7])
poll_seconds = float(sys.argv[8])
app_id = sys.argv[9]
state_dir = sys.argv[10]
fingerprint = sys.argv[11]
uses_chrome = sys.argv[12]
port_probe = f"{sys.argv[13]}/android-adb.py"
host_lock = f"{sys.argv[13]}/android-host-lock.py"
lock_seconds = sys.argv[14]


def read_number(path: Path) -> int | None:
    try:
        return int(path.read_text(encoding="utf-8").strip())
    except (OSError, ValueError):
        return None


def assign_port(slot: int) -> int:
    port_path = pool_dir / f"slot-{slot}.port"
    if base_port is not None:
        port = base_port + 2 * slot
    else:
        recorded = read_number(port_path)
        if recorded is not None and slot_emulator_runs(slot):
            return recorded
        others = (read_number(path) for path in pool_dir.glob("slot-*.port") if path != port_path)
        reserved = [str(port) for port in others if port is not None]
        probe = subprocess.run(
            [sys.executable, port_probe, "--free-console-port", *reserved],
            stdout=subprocess.PIPE,
            text=True,
            check=False,
        )
        if probe.returncode:
            raise SystemExit(probe.returncode)
        port = int(probe.stdout)
    tmp_path = pool_dir / f".slot-{slot}.port.{os.getpid()}.tmp"
    tmp_path.write_text(f"{port}\n", encoding="utf-8")
    os.replace(tmp_path, port_path)
    return port


def slot_emulator_runs(slot: int) -> bool:
    pid = read_number(pool_dir / f"slot-{slot}.pid")
    command = subprocess.run(
        ["ps", "-ww", "-o", "args=", "-p", str(pid)], capture_output=True, text=True, check=False
    )
    return f" -avd baukit-pool-{slot}-" in command.stdout


def start_of(pid: str) -> str:
    """When the process started, empty once it ended."""
    result = subprocess.run(
        [sys.executable, host_lock, "started", pid], capture_output=True, text=True, check=False
    )
    return result.stdout.strip()


def read_lease(path: Path) -> dict[str, str]:
    data: dict[str, str] = {}
    try:
        for line in path.read_text(encoding="utf-8").splitlines():
            key, sep, value = line.partition("=")
            if sep:
                data[key.strip()] = value.strip()
    except OSError:
        return {}
    return data


def is_stale(lease: dict[str, str], now: float) -> bool:
    try:
        claimed_at = float(lease.get("claimed_at", "0"))
        lease_ttl = float(lease.get("ttl", str(ttl)))
    except ValueError:
        return True
    if lease.get("state_dir") == state_dir:
        return True
    started = start_of(lease.get("owner_pid", ""))
    if not started or lease.get("owner_started", started) != started:
        return True
    return now - claimed_at > lease_ttl


def take_pool_lock(descriptor: int) -> None:
    command = [sys.executable, host_lock, "lock", str(descriptor), str(lock_path), lock_seconds]
    if subprocess.run(command, pass_fds=[descriptor], check=False).returncode:
        raise SystemExit(1)


lock_path = pool_dir / "pool.lock"
owner_started = start_of(str(owner_pid))
deadline = time.monotonic() + wait_seconds

while True:
    recovered: list[tuple[int, str, str, str, str]] = []
    claimed: list[tuple[int, str]] = []
    with lock_path.open("a+", encoding="utf-8") as lock_file:
        take_pool_lock(lock_file.fileno())
        now = time.time()
        free_slots: list[int] = []
        for slot in range(pool_size):
            lease_path = pool_dir / f"slot-{slot}.lease"
            if lease_path.exists():
                lease = read_lease(lease_path)
                if is_stale(lease, now):
                    recovered.append(
                        (
                            slot,
                            lease.get("serial") or "emulator-unknown",
                            lease.get("app_id", ""),
                            lease.get("owner_pid", "unknown"),
                            lease.get("chrome", "0"),
                        )
                    )
                    free_slots.append(slot)
            else:
                free_slots.append(slot)
        if len(free_slots) >= requested:
            ports = {slot: assign_port(slot) for slot in free_slots[:requested]}
            for slot, *_ in recovered:
                (pool_dir / f"slot-{slot}.lease").unlink(missing_ok=True)
            for slot, port in ports.items():
                serial = f"emulator-{port}"
                lease_path = pool_dir / f"slot-{slot}.lease"
                tmp_path = pool_dir / f".slot-{slot}.lease.{os.getpid()}.tmp"
                tmp_path.write_text(
                    f"owner_pid={owner_pid}\n"
                    f"owner_started={owner_started}\n"
                    f"claimed_at={int(now)}\n"
                    f"ttl={ttl}\n"
                    f"serial={serial}\n"
                    f"avd=baukit-pool-{slot}-{fingerprint}\n"
                    f"fingerprint={fingerprint}\n"
                    f"chrome={uses_chrome}\n"
                    f"app_id={app_id}\n"
                    f"state_dir={state_dir}\n",
                    encoding="utf-8",
                )
                os.replace(tmp_path, lease_path)
                (pool_dir / f"slot-{slot}.idle").unlink(missing_ok=True)
                claimed.append((slot, serial))
    if claimed:
        for slot, serial, old_app, old_pid, old_chrome in recovered:
            print(f"RECOVER {slot} {serial} {old_pid} {old_chrome} {old_app}")
        for slot, serial in claimed:
            print(f"CLAIM {slot} {serial}")
        raise SystemExit(0)
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        print(
            f"qa: warm Android emulator pool had no {requested} free slot(s) of {pool_size} within {wait_seconds:g} s",
            file=sys.stderr,
        )
        raise SystemExit(3)
    time.sleep(min(max(poll_seconds, 0.05), remaining))
PYPOOL
}

warm_pool_release_slot_file() {
  local slot="$1"
  mkdir -p "$warm_pool_dir"
  with_pool_lock python3 - "$warm_pool_dir" "$slot" "$state_dir" <<'PYREL'
import os
import sys
import time
from pathlib import Path

pool_dir = Path(sys.argv[1])
slot = sys.argv[2]
state_dir = sys.argv[3]
lease_path = pool_dir / f"slot-{slot}.lease"
idle_path = pool_dir / f"slot-{slot}.idle"
if lease_path.is_file():
    lines = lease_path.read_text(encoding="utf-8").splitlines()
    owner_state = next(
        (line.partition("=")[2].strip() for line in lines if line.startswith("state_dir=")),
        "",
    )
    if not owner_state or owner_state == state_dir:
        lease_path.unlink(missing_ok=True)
        now = f"{time.time():.3f}"
        tmp_idle = pool_dir / f".slot-{slot}.idle.{os.getpid()}.tmp"
        tmp_idle.write_text(f"{now}\n", encoding="utf-8")
        os.replace(tmp_idle, idle_path)
        print(now)
PYREL
}

warm_pool_clean_app() {
  local serial="$1" pkg="$2" clear_chrome="${3:-0}"
  if [[ -n "$pkg" ]]; then
    adb_bounded -s "$serial" shell pm clear "$pkg" >/dev/null 2>&1 || true
    adb_bounded -s "$serial" uninstall "$pkg" >/dev/null 2>&1 || true
  fi
  if [[ "$clear_chrome" == 1 ]] || declare -F warm_chrome >/dev/null 2>&1; then
    adb_bounded -s "$serial" shell pm clear com.android.chrome >/dev/null 2>&1 || true
  fi
  adb_bounded -s "$serial" reverse --remove-all >/dev/null 2>&1 || true
}

warm_pool_emulator_online() {
  local state
  state="$(adb_bounded -s "$1" get-state 2>/dev/null | tr -d '\r')" || return 1
  [[ "$state" == device ]]
}

warm_pool_emulator_healthy() {
  local serial="$1" boot_completed
  warm_pool_emulator_online "$serial" || return 1
  boot_completed="$(adb_bounded -s "$serial" shell getprop sys.boot_completed 2>/dev/null | tr -d '\r')" || return 1
  [[ "$boot_completed" == 1 ]] || return 1
  python3 "${root:?}/mobile/scripts/qa/android-adb.py" --systemui-answers "${adb:?}" "$serial" || return 1
  python3 "${root:?}/mobile/scripts/qa/android-adb.py" --check-health "${adb:?}" "$serial" "$state_dir/android-health.log" >/dev/null 2>&1
}

# Whether the emulator with the serial is the one this pool started for the slot.
warm_pool_slot_has_emulator() {
  process_runs_avd "$(warm_pool_slot_pid "$1")" "baukit-pool-$1-[^[:space:]]+[[:space:]]+-ports?[[:space:]]${2#emulator-}(,[0-9]+)?"
}

warm_pool_stop_slot_emulator() {
  local slot="$1" serial="$2" pid avd="baukit-pool-$1-[^[:space:]]+"
  pid="$(warm_pool_slot_pid "$slot")"
  if process_runs_avd "$pid" "$avd"; then
    stop_emulator_process "$serial" "$pid" "$avd" || return "$?"
  else
    drop_snapshot_of_dead_emulator "$warm_pool_dir/slot-$slot.pid" || return "$?"
  fi
  rm -f "$warm_pool_dir/slot-$slot.pid" "$warm_pool_dir/slot-$slot.snapshot"
}

ensure_warm_pool_avd() {
  local slot="$1" pool_avd base_dir="${avd_home:?}/${avd_name:?}.avd" pool_avd_dir
  pool_avd="$(warm_pool_slot_avd "$slot")"
  pool_avd_dir="$avd_home/$pool_avd.avd"
  [[ -f "$base_dir/config.ini" ]] || {
    echo "qa: AVD '$avd_name' has no config.ini; run 'make qa-android-setup'" >&2
    exit 1
  }
  if cmp -s "$base_dir/config.ini" "$pool_avd_dir/baukit-base-config.ini"; then
    return 0
  fi
  if [[ -d "$pool_avd_dir" ]]; then
    echo "qa: recreating pool AVD '$pool_avd' because '$avd_name' changed its config"
    rm -rf "$pool_avd_dir"
  fi
  mkdir -p "$pool_avd_dir"
  cp "$base_dir/config.ini" "$pool_avd_dir/config.ini"
  {
    echo "avd.ini.encoding=UTF-8"
    echo "path=$pool_avd_dir"
    echo "path.rel=avd/$pool_avd.avd"
    grep '^target=' "$avd_home/$avd_name.ini" 2>/dev/null || true
  } >"$avd_home/$pool_avd.ini"
  cp "$base_dir/config.ini" "$pool_avd_dir/baukit-base-config.ini"
}

# Everything here changes the guest, so it also keys the snapshot name.
set_guest_args() {
  guest_args=(
    -camera-back none
    -camera-front none
    -memory "${emulator_memory_mb:?}"
    -cores "${emulator_cores:?}"
    -gpu "${gpu_mode:?}"
  )
  if [[ -n "${emulator_features:-}" ]]; then
    guest_args+=(-feature "$emulator_features")
  fi
  if [[ -n "${emulator_accel:-}" ]]; then
    guest_args+=(-accel "$emulator_accel")
  fi
  if [[ -n "${qa_emulator_args[*]:-}" ]]; then
    guest_args+=("${qa_emulator_args[@]}")
  fi
}

snapshot_name_for() {
  python3 "${root:?}/mobile/scripts/qa/android-adb.py" --snapshot-name "$1" "${sdk_root:?}" "${snapshot_schema:?}" "${guest_args[@]}"
}

lock_warm_pool_snapshot() {
  mkdir -p "$1"
  exec 9>"$1/.baukit-snapshot.lock"
  host_lock lock 9 "$1/.baukit-snapshot.lock" "$snapshot_lock_seconds" || exit 1
}

launch_warm_pool_emulator() {
  local slot="$1" port="$2" pool_avd="$3" snapshot_name="$4" snapshot_ready="$5"
  local log="$warm_pool_dir/slot-$slot.log"
  rm -f "$warm_pool_dir/slot-$slot.snapshot"
  require_free_emulator_ports "$port" BAUKIT_QA_ANDROID_POOL_BASE_PORT || exit 1
  local emulator_args=(
    -avd "$pool_avd"
    -port "$port"
    -no-snapshot-save
    -no-audio
    -no-boot-anim
    -no-metrics
    -skip-adb-auth
    "${guest_args[@]}"
  )
  if [[ -f "$snapshot_ready" ]]; then
    emulator_args+=(-snapshot "$snapshot_name")
    record_loaded_snapshot "$warm_pool_dir/slot-$slot.pid" "$snapshot_ready" || exit 1
  else
    explain_cold_boot "$snapshot_ready"
    emulator_args+=(-no-snapshot-load)
  fi
  if [[ "${BAUKIT_QA_HEADLESS:-0}" == 1 ]]; then
    emulator_args+=(-no-window)
  fi
  mkdir -p "$warm_pool_dir/renderer"
  printf '[Processor]\nThreadCount=%s\n[Testing]\nDisableServer=1\n' "${renderer_threads:?}" > "$warm_pool_dir/renderer/SwiftShader.ini"
  hold_signals
  (
    close_inherited_fds
    cd "$warm_pool_dir/renderer" || exit
    exec env LP_NUM_THREADS="$renderer_threads" nohup \
      bash "${root:?}/mobile/scripts/qa/android-emulator.sh" "${emulator:?}" "${emulator_args[@]}"
  ) >"$log" 2>&1 &
  record_emulator "$warm_pool_dir/slot-$slot.pid" "$!" || exit 1
  release_signals
}

await_warm_pool_boot() {
  local slot="$1" serial="$2" pid status=0
  pid="$(warm_pool_slot_pid "$slot")"
  python3 "$root/mobile/scripts/qa/android-adb.py" --wait-for-boot "${adb:?}" "$serial" "$pid" || status=$?
  ((status == 0)) || report_emulator_exit "$serial" "$pid" "$warm_pool_dir/slot-$slot.log"
  ((status == 0)) || return "$status"
  drop_refused_snapshot "$warm_pool_dir/slot-$slot.pid" "$warm_pool_dir/slot-$slot.log"
}

warm_pool_snapshot_name() {
  snapshot_name_for "${avd_home:?}/$(warm_pool_slot_avd "$1").avd/config.ini"
}

warm_pool_slot_has_snapshot() {
  local name
  name="$(warm_pool_snapshot_name "$1")" || exit 1
  [[ -f "$avd_home/$(warm_pool_slot_avd "$1").avd/$name.ready" ]]
}

# Only a stopped AVD can be copied, so this runs before the claimed slots boot.
seed_warm_pool_slots() {
  local slot slot_serial base_serial="" snapshot_name base_dir
  local -a unseeded=()
  base_dir="${avd_home:?}/$(warm_pool_slot_avd 0).avd"
  while read -r slot slot_serial _; do
    ensure_warm_pool_avd "$slot"
    if [[ "$slot" == 0 ]]; then
      base_serial="$slot_serial"
    elif ! warm_pool_slot_has_snapshot "$slot"; then
      unseeded+=("$slot")
      warm_pool_stop_slot_emulator "$slot" "$slot_serial"
    fi
  done <"$warm_pool_leases"
  [[ -n "${unseeded[*]:-}" ]] || return 0
  if [[ -n "$base_serial" ]]; then
    if ! warm_pool_slot_has_snapshot 0; then
      warm_pool_stop_slot_emulator 0 "$base_serial"
      boot_warm_pool_slot 0 "$base_serial"
    fi
    warm_pool_stop_slot_emulator 0 "$base_serial"
  fi
  for slot in "${unseeded[@]}"; do
    snapshot_name="$(warm_pool_snapshot_name "$slot")"
    python3 "${root:?}/mobile/scripts/qa/android-adb.py" --seed-clone "$base_dir" "$avd_home/$(warm_pool_slot_avd "$slot").avd" "$snapshot_name" ||
      echo "qa: slot $slot cold-boots because slot 0 has no stopped $snapshot_name snapshot to copy"
  done
}

prepare_warm_pool_emulator() {
  local serial="$1"
  python3 "$root/mobile/scripts/qa/android-adb.py" --wait-until-ready "$adb" "$serial" "$state_dir/android-health.log" || return 1
  ((${android_wifi:?})) || return 0
  adb_bounded -s "$serial" shell cmd connectivity airplane-mode disable >/dev/null || return 1
  adb_bounded -s "$serial" shell svc wifi enable >/dev/null || return 1
  python3 "$root/mobile/scripts/qa/android-adb.py" --wait-for-wifi-route "$adb" "$serial" || return 1
}

load_warm_pool_snapshot() {
  local slot="$1" serial="$2" port="$3" pool_avd="$4" snapshot_name="$5" snapshot_ready="$6"
  echo "qa: booting warm pool emulator $serial (slot $slot) from snapshot $snapshot_name"
  launch_warm_pool_emulator "$slot" "$port" "$pool_avd" "$snapshot_name" "$snapshot_ready"
  if await_warm_pool_boot "$slot" "$serial"; then
    [[ -f "$snapshot_ready" ]] || return 1
    ! prepare_warm_pool_emulator "$serial" || return 0
  fi
  drop_snapshot "$snapshot_ready" "$serial did not get ready from snapshot $snapshot_name"
  warm_pool_stop_slot_emulator "$slot" "$serial" || exit
  return 1
}

save_warm_pool_snapshot() {
  local slot="$1" serial="$2" port="$3" pool_avd="$4" snapshot_name="$5" snapshot_ready="$6"
  local pool_avd_dir="$avd_home/$pool_avd.avd"
  if ! warm_pool_slot_has_emulator "$slot" "$serial"; then
    echo "qa: cold-booting warm pool emulator $serial (slot $slot) to save golden snapshot $snapshot_name"
    launch_warm_pool_emulator "$slot" "$port" "$pool_avd" "$snapshot_name" "$snapshot_ready"
    await_warm_pool_boot "$slot" "$serial" || return 1
  fi
  prepare_warm_pool_emulator "$serial" || return 1
  if declare -F warm_chrome >/dev/null 2>&1; then
    warm_chrome "$serial" || return 1
  fi
  python3 "$root/mobile/scripts/qa/android-adb.py" --settle "$adb" "$serial" || return 1
  python3 "$root/mobile/scripts/qa/android-adb.py" --wait-for-idle "$adb" "$serial" || return 1
  python3 "$root/mobile/scripts/qa/android-adb.py" --check-health "$adb" "$serial" "$state_dir/android-health.log" || return 1
  adb_bounded -s "$serial" logcat -b all -c >/dev/null || return 1
  rm -rf "$pool_avd_dir/snapshots/$snapshot_name"
  python3 "$root/mobile/scripts/qa/android-adb.py" --save-snapshot "$adb" "$serial" "$snapshot_name" || return 1
  mark_snapshot_ready "$snapshot_ready"
  echo "qa: saved warm pool golden snapshot $snapshot_name"
  python3 "$root/mobile/scripts/qa/android-adb.py" --prune-snapshots "$pool_avd_dir" "$snapshot_name" "$pool_avd" || return 1
  delete_stale_snapshot_tags "$serial" "$pool_avd_dir" "$snapshot_name" "$pool_avd"
}

boot_warm_pool_slot() {
  local slot="$1" serial="$2" pool_avd snapshot_name
  pool_avd="$(warm_pool_slot_avd "$slot")"
  ensure_warm_pool_avd "$slot"
  snapshot_name="$(warm_pool_snapshot_name "$slot")"
  local snapshot_ready="${avd_home:?}/$pool_avd.avd/$snapshot_name.ready"
  local boot=("$slot" "$serial" "$(warm_pool_slot_port "$slot")" "$pool_avd" "$snapshot_name" "$snapshot_ready")
  if [[ -f "$snapshot_ready" ]] && load_warm_pool_snapshot "${boot[@]}"; then
    warm_pool_write_slot_meta "$slot"
    return "$?"
  fi
  lock_warm_pool_snapshot "$avd_home/$pool_avd.avd"
  if ! { [[ -f "$snapshot_ready" ]] && load_warm_pool_snapshot "${boot[@]}"; }; then
    save_warm_pool_snapshot "${boot[@]}" || exit 1
  fi
  exec 9>&-
  warm_pool_write_slot_meta "$slot"
}

release_warm_pool_devices() {
  [[ -f "$warm_pool_leases" ]] || return 0
  local slot leased_serial leased_app leased_chrome released_at released=()
  while read -r slot leased_serial leased_app leased_chrome; do
    [[ -n "$slot" && -n "$leased_serial" ]] || continue
    grep -Fxq "state_dir=$state_dir" "$warm_pool_dir/slot-$slot.lease" 2>/dev/null || continue
    if [[ -n "$sdk_root" && -x "$adb" ]]; then
      if warm_pool_slot_has_emulator "$slot" "$leased_serial" && warm_pool_emulator_online "$leased_serial"; then
        warm_pool_clean_app "$leased_serial" "$leased_app" "${leased_chrome:-0}"
      else
        warm_pool_stop_slot_emulator "$slot" "$leased_serial" || return "$?"
      fi
    fi
    released_at="$(warm_pool_release_slot_file "$slot")" || return "$?"
    if [[ -n "$released_at" ]]; then
      warm_pool_schedule_idle_reaper "$slot" "$leased_serial" "$released_at"
    fi
    released+=("$leased_serial")
  done <"$warm_pool_leases"
  rm -f "$warm_pool_leases" "$state_dir/android-serial"
  if [[ -n "${released[*]:-}" ]]; then
    echo "qa: released warm pool emulator(s) ${released[*]} (kept warm for next project)"
  fi
}

release_warm_pool_after_failure() {
  ! release_warm_pool_devices || release_emulator_host
}

acquire_warm_pool_devices() {
  local requested="$emulator_count" line kind slot claimed_serial old_pid old_chrome old_app claim_output status=0 uses_chrome
  local -a claim_lines=()
  if ((requested > warm_pool_size)); then
    echo "qa: capping requested emulators from $requested to BAUKIT_QA_ANDROID_POOL_SIZE=$warm_pool_size"
    requested="$warm_pool_size"
  fi
  mkdir -p "$state_dir"
  emulator_features="-Vulkan"
  if ((android_wifi)); then
    emulator_features="$emulator_features,-WiFiPacketStream"
  fi
  set_guest_args
  warm_pool_fingerprint="$(warm_pool_env_fingerprint)"
  uses_chrome="$(warm_pool_uses_chrome)"
  warm_pool_reap_idle_slots
  clean_up_on_failure release_warm_pool_after_failure
  hold_signals
  claim_output="$(warm_pool_claim_slots "$requested")" || status=$?
  ((status == 0)) || exit "$status"
  mapfile -t claim_lines <<<"$claim_output"
  : >"$warm_pool_leases"
  : >"$state_dir/android-serial"
  serials=()
  for line in "${claim_lines[@]}"; do
    read -r kind slot claimed_serial old_pid old_chrome old_app <<<"$line"
    if [[ "$kind" == RECOVER ]]; then
      echo "qa: recovering stale warm-pool lease on slot $slot ($claimed_serial, owner_pid=$old_pid)" >&2
      if warm_pool_slot_has_emulator "$slot" "$claimed_serial"; then
        warm_pool_clean_app "$claimed_serial" "$old_app" "${old_chrome:-0}"
      fi
    elif [[ "$kind" == CLAIM ]]; then
      kill_pid_file "$warm_pool_dir/slot-$slot.reaper.pid"
      printf '%s %s %s %s\n' "$slot" "$claimed_serial" "$qa_app_id" "$uses_chrome" >>"$warm_pool_leases"
      printf '%s\n' "$claimed_serial" >>"$state_dir/android-serial"
      serials+=("$claimed_serial")
    fi
  done
  [[ -n "${serials[*]:-}" ]] || {
    echo "qa: warm pool returned no emulator slots" >&2
    exit 1
  }
  serial="${serials[0]}"
  release_signals
  end_unrecorded_pool_emulators || exit 1
  seed_warm_pool_slots
  while read -r slot claimed_serial _ _; do
    [[ -n "$slot" && -n "$claimed_serial" ]] || continue
    local reusable=0
    if warm_pool_slot_meta_matches "$slot" && warm_pool_slot_has_emulator "$slot" "$claimed_serial" && warm_pool_emulator_healthy "$claimed_serial"; then
      reusable=1
      adb_bounded -s "$claimed_serial" reverse --remove-all >/dev/null 2>&1 || true
      adb_bounded -s "$claimed_serial" logcat -b all -c >/dev/null 2>&1 || true
      if ((${android_wifi:?})); then
        if ! {
          adb_bounded -s "$claimed_serial" shell cmd connectivity airplane-mode disable >/dev/null &&
          adb_bounded -s "$claimed_serial" shell svc wifi enable >/dev/null &&
          python3 "$root/mobile/scripts/qa/android-adb.py" --wait-for-wifi-route "$adb" "$claimed_serial"
        }; then
          reusable=0
        fi
      fi
    fi
    if ((reusable)); then
      echo "qa: reusing warm pool emulator $claimed_serial (slot $slot)"
    else
      echo "qa: warm pool emulator $claimed_serial (slot $slot) is not ready; booting fresh" >&2
      warm_pool_stop_slot_emulator "$slot" "$claimed_serial"
      boot_warm_pool_slot "$slot" "$claimed_serial"
    fi
  done <"$warm_pool_leases"
}
