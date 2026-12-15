# shellcheck shell=bash
# Sourced by android-env.sh. With BAUKIT_QA_DEVICE_BROKER set to a pruefstand URL, the QA
# environment leases emulators from the broker instead of booting local AVDs. With
# BAUKIT_QA_DEVICE_PORT_FORWARD set to a kube context, the lease runs in the background with
# --port-forward and releases its leases when it gets SIGTERM. A watchdog sends the lease client
# SIGTERM when the owner exits, or when this script dies before the lease completed. When the broker
# has no free emulators in time, or a leased one does not get ready, and local AVDs are installed,
# the environment boots local emulators instead.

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
forward_poll_seconds=1
forward_watchdog_seconds=2
forward_release_seconds=60
seconds_per_minute=60
seconds_per_hour=3600

local_fallback="${state_dir:?}/android-local"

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

kill_pid_file() {
  [[ -f "$1" ]] || return 0
  kill "$(<"$1")" 2>/dev/null || true
  rm -f "$1"
}

stop_broker_heartbeat() { kill_pid_file "$broker_heartbeat_pid"; }

process_alive() {
  local state
  state="$(ps -o stat= -p "$1" 2>/dev/null)" || return 1
  [[ "$state" != Z* ]]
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
  pid="$(<"$forward_pid")"
  if ! process_alive "$pid"; then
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
    stop_forwarding_lease || return
  elif [[ -f "$broker_leases" ]]; then
    release_by_broker || return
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
  (
    close_inherited_fds
    PRUEFSTAND_URL="$BAUKIT_QA_DEVICE_BROKER" exec pruefstand lease "$@"
  ) </dev/null >"$lease_output" &
  lease_client_pid="$!"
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

release_leases_on_failure() {
  local status=$?
  trap - EXIT
  ((status == 0)) && return 0
  stop_lease_client || true
  release_leased_devices || true
  rm -f "$state_dir/android-serial"
  exit "$status"
}

start_broker_heartbeat() {
  local owner="${BAUKIT_QA_DEVICE_OWNER_PID:-$PPID}" interval="${BAUKIT_QA_DEVICE_HEARTBEAT_SECONDS:-60}"
  local -a ids
  [[ "$interval" =~ ^[1-9][0-9]*$ ]] || { echo "qa: BAUKIT_QA_DEVICE_HEARTBEAT_SECONDS must be a positive integer" >&2; return 2; }
  mapfile -t ids < <(broker_lease_ids)
  (
    close_inherited_fds
    while kill -0 "$owner" 2>/dev/null; do
      sleep "$interval"
      broker_cli heartbeat "${ids[@]}" >/dev/null || exit
    done
  ) </dev/null >>"$state_dir/android-heartbeat.log" 2>&1 &
  printf '%s\n' "$!" >"$broker_heartbeat_pid"
}

start_lease_watchdog() {
  local owner="${BAUKIT_QA_DEVICE_OWNER_PID:-$PPID}" lease="$1" script="${BAUKIT_QA_DEVICE_LEASE_SCRIPT_PID:-$$}"
  : >"$lease_pending"
  (
    close_inherited_fds
    while kill -0 "$lease" 2>/dev/null; do
      if ! kill -0 "$owner" 2>/dev/null || { [[ -f "$lease_pending" ]] && ! process_alive "$script"; }; then
        kill -TERM "$lease" 2>/dev/null
        exit
      fi
      sleep "$forward_watchdog_seconds"
    done
  ) </dev/null >>"$state_dir/android-heartbeat.log" 2>&1 &
  printf '%s\n' "$!" >"$lease_watchdog_pid"
}

start_forwarding_lease() {
  : >"$forward_output"
  (
    close_inherited_fds
    PRUEFSTAND_URL="$BAUKIT_QA_DEVICE_BROKER" exec pruefstand lease "$@" --port-forward "$BAUKIT_QA_DEVICE_PORT_FORWARD"
  ) </dev/null >"$forward_output" 2>"$forward_log" &
  printf '%s\n' "$!" >"$forward_pid"
}

forwarded_serial_count() { grep -c 'ANDROID_SERIAL=' "$forward_output" || true; }

await_forwarded_serials() {
  local pid status=0 limit start="${BAUKIT_QA_DEVICE_PORT_FORWARD_START_SECONDS:-120}"
  pid="$(<"$forward_pid")"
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

lease_devices() {
  local status=0 leased=0
  local -a extra flags
  read -ra extra <<<"${BAUKIT_QA_DEVICE_BROKER_ARGS:-}"
  mkdir -p "$state_dir"
  trap release_leases_on_failure EXIT
  flags=(
    --api "${BAUKIT_QA_ANDROID_API_LEVEL:-36}"
    --count "${emulator_count:?}"
    --ttl "${BAUKIT_QA_DEVICE_LEASE_TTL:-30m}"
    --wait "${BAUKIT_QA_DEVICE_LEASE_WAIT:-10m}"
    "${extra[@]}"
  )
  trap 'exit 130' INT
  trap 'exit 143' TERM
  if broker_port_forward; then
    start_forwarding_lease "${flags[@]}"
    start_lease_watchdog "$(<"$forward_pid")"
    await_forwarded_serials || status=$?
  else
    start_lease_client "${flags[@]}"
    start_lease_watchdog "$lease_client_pid"
    await_lease_client || status=$?
  fi
  trap - INT TERM
  if ((status == 3)); then
    echo "qa: the device broker had no $emulator_count free emulators within ${BAUKIT_QA_DEVICE_LEASE_WAIT:-10m}" >&2
    broker_port_forward && echo "qa: BAUKIT_QA_DEVICE_PORT_FORWARD=$BAUKIT_QA_DEVICE_PORT_FORWARD leased through kubectl port-forward" >&2
    exit 3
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
