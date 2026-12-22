#!/bin/sh
# Usage: redis-ha.sh server|sentinel|acl-reload|exporter-password
set -eu

master_name="${REDIS_MASTER_NAME:-mymaster}"
peer_count="${REDIS_PEER_COUNT:-3}"
headless="${REDIS_HEADLESS:-redis-headless}"
namespace="${POD_NAMESPACE:-platform-redis}"
cluster_domain="${CLUSTER_DOMAIN:-cluster.local}"
sentinel_conf="${SENTINEL_CONF:-/sentinel/sentinel.conf}"
# Set by components/redis-ha-acl to the mounted redis-ha-acl Secret; empty keeps Redis unauthenticated.
acl_dir="${REDIS_ACL_DIR:-}"
acl_conf="${REDIS_ACL_CONF:-/tmp/redis-acl.conf}"
# Redis loads this copy of users.acl with the reload user appended; the Secret mount stays read-only.
acl_file="${REDIS_ACL_FILE:-/tmp/redis-users.acl}"
acl_reload_token="${REDIS_ACL_RELOAD_TOKEN:-/tmp/redis-acl-reload.token}"
acl_reload_user=baukit-acl-reload
acl_poll_seconds="${ACL_POLL_SECONDS:-5}"
# redis_exporter --redis.password-file: a JSON map from the scrape URI, with the user, to the password.
exporter_password_file="${REDIS_EXPORTER_PASSWORD_FILE:-/exporter/passwords.json}"
exporter_uri="${REDIS_EXPORTER_URI:-redis://monitor@127.0.0.1:6379}"
# A users.acl that Redis rejected is retried this often, so redis_commands_failed_calls_total keeps rising.
acl_retry_seconds="${ACL_RETRY_SECONDS:-60}"
# Set by components/redis-ha-tls to the mounted server certificate Secret; empty keeps Redis on plain TCP.
tls_dir="${REDIS_TLS_DIR:-}"
# The acl-reload sidecar writes the checksum of the files that the local Redis accepted to the pod's tmp volume.
tls_accepted_file="${REDIS_TLS_ACCEPTED_FILE:-/tmp/redis-tls-accepted.sha256}"
# With TLS the containers of the pod talk over these sockets, so an expired certificate cannot block its own reload.
redis_socket="${REDIS_SOCKET:-/tmp/redis.sock}"
sentinel_socket="${SENTINEL_SOCKET:-/tmp/sentinel.sock}"
tls_poll_seconds="${TLS_POLL_SECONDS:-5}"
# Pods see a new certificate at about the same time. The ordinal spreads their Sentinel restarts.
sentinel_restart_step_seconds="${SENTINEL_RESTART_STEP_SECONDS:-15}"
# 0 polls forever; tests set a bound.
acl_poll_limit="${ACL_POLL_LIMIT:-0}"
local_wait_attempts="${LOCAL_WAIT_ATTEMPTS:-24}"
retry_seconds="${RETRY_SECONDS:-5}"
pod_name="${POD_NAME:-$(hostname)}"
statefulset="${pod_name%-*}"
ordinal="${pod_name##*-}"

# Two Sentinels that see the master die at the same moment reach odown together, each votes for itself and
# the election fails. Sentinel retries twice the failover timeout later with under 1 s of jitter, which split
# again on a loaded CI node. A detection delay that differs per pod lets one Sentinel ask for votes before
# the other starts its own failover, and the short failover timeout leaves room for several retries.
down_after_base_ms=5000
down_after_step_ms=2000
down_after_ms=$((down_after_base_ms + ordinal * down_after_step_ms))
max_down_after_ms=$((down_after_base_ms + (peer_count - 1) * down_after_step_ms))
failover_timeout_ms=10000
split_vote_retries=3
# Redis Sentinel holds TILT mode for a fixed 30 s after its timer stalls; it neither votes nor fails over then.
sentinel_tilt_ms=30000
# A restarted master that is still reported as master waits for detection, one TILT period, the split-vote
# retries and the promotion, because starting as master without persistence would make the replicas resync
# to an empty data set.
self_wait_ms=$((max_down_after_ms + sentinel_tilt_ms + (2 * split_vote_retries + 1) * failover_timeout_ms))
self_wait_seconds="${SELF_WAIT_SECONDS:-$((self_wait_ms / 1000))}"
poll_seconds=$((retry_seconds > 0 ? retry_seconds : 1))
self_wait_attempts=$((self_wait_seconds / poll_seconds + 1))

# kube-router rejects a new pod's traffic until it programs the pod IP, which took over 15 s on CI runners.
# redis-0 starting as master while the peers are unreachable would make them resync to an empty data set,
# so it waits longer than the other pods, which only pick a master to follow.
bootstrap_wait_seconds="${BOOTSTRAP_WAIT_SECONDS:-60}"
if [ "$ordinal" = "0" ]; then
  default_no_answer_attempts=$((bootstrap_wait_seconds / poll_seconds + 1))
else
  default_no_answer_attempts=3
fi
no_answer_attempts="${NO_ANSWER_ATTEMPTS:-$default_no_answer_attempts}"

fqdn() {
  printf '%s-%s.%s.%s.svc.%s' "$statefulset" "$1" "$headless" "$namespace" "$cluster_domain"
}

self="$(fqdn "$ordinal")"
bootstrap="$(fqdn 0)"

log() {
  printf 'redis-ha: %s\n' "$*" >&2
}

ask_sentinel() {
  set -- -t 2 -h "$1" -p 26379 --raw
  if [ -n "$tls_dir" ]; then
    set -- "$@" --tls --cacert "$tls_dir/ca.crt"
  fi
  timeout 3 redis-cli "$@" SENTINEL get-master-addr-by-name "$master_name" 2>/dev/null | head -n 1
}

# Prints one line per distinct master that a peer Sentinel reports.
reported_masters() {
  i=0
  while [ "$i" -lt "$peer_count" ]; do
    if [ "$i" != "$ordinal" ]; then
      answer="$(ask_sentinel "$(fqdn "$i")" || true)"
      case "$answer" in
        "" | *ERR* | *IDONTKNOW*) ;;
        *) printf '%s\n' "$answer" ;;
      esac
    fi
    i=$((i + 1))
  done | sort -u
}

# Prints the master this pod should follow, or "self" to start as master.
# Arguments: attempts while peers report no master, attempts while they report this pod or disagree.
decide_master() {
  attempt=1
  while :; do
    masters="$(reported_masters)"
    count="$(printf '%s' "$masters" | grep -c . || true)"
    if [ "$count" = "0" ] && [ "$attempt" -lt "$1" ]; then
      log "no Sentinel answered yet (attempt $attempt)"
      attempt=$((attempt + 1))
      sleep "$retry_seconds"
      continue
    fi
    if [ "$count" = "0" ]; then
      if [ "$ordinal" = "0" ]; then
        log "no Sentinel answered; bootstrapping as master"
        echo self
      else
        log "no Sentinel answered; following $bootstrap"
        echo "$bootstrap"
      fi
      return 0
    fi
    if [ "$count" = "1" ] && [ "$masters" != "$self" ]; then
      log "Sentinels report master $masters"
      echo "$masters"
      return 0
    fi
    if [ "$attempt" -ge "$2" ]; then
      if [ "$masters" = "$self" ]; then
        log "Sentinels still agree this pod is master; starting as master"
        echo self
        return 0
      fi
      log "Sentinels disagree on the master: $(printf '%s' "$masters" | tr '\n' ' ')"
      return 1
    fi
    log "waiting for Sentinels to agree on a master other than this pod (attempt $attempt)"
    attempt=$((attempt + 1))
    sleep "$retry_seconds"
  done
}

acl_secret() {
  cat "$acl_dir/$1"
}

# Creates the pod-local password of the reload user. Only the redis container creates it, at start, on the
# pod's tmp volume, so it survives a container restart and the acl-reload sidecar reads the same one.
ensure_reload_token() {
  [ ! -s "$acl_reload_token" ] || return 0
  (
    umask 077
    head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' >"$acl_reload_token.$$"
  )
  mv "$acl_reload_token.$$" "$acl_reload_token"
}

# Copies users.acl from the Secret and appends the reload user, which may run ACL LOAD, with TLS also
# CONFIG SET to reread the certificate, and nothing else.
# Appending keeps the line numbers in Redis errors equal to those of the Secret's users.acl.
write_acl_file() {
  digest="$(sha256sum "$acl_reload_token" | cut -d ' ' -f 1)"
  # mktemp, not $$: the redis and acl-reload containers each run this script as PID 1.
  staged="$(mktemp "$acl_file.XXXXXX")"
  reload_rights='+acl|load'
  if [ -n "$tls_dir" ]; then
    reload_rights="$reload_rights +config|set"
  fi
  {
    awk 1 "$acl_dir/users.acl"
    printf 'user %s on #%s resetkeys resetchannels -@all %s\n' "$acl_reload_user" "$digest" "$reload_rights"
  } >"$staged"
  mv "$staged" "$acl_file"
}

# Writes the ACL file path and replication credentials to a private config file, so the password never
# appears on the redis-server command line.
write_acl_conf() {
  ensure_reload_token
  write_acl_file
  (
    umask 077
    printf '%s\n' \
      "aclfile $acl_file" \
      'masteruser replication' \
      "masterauth $(acl_secret replication-password)" \
      >"$acl_conf"
  )
}

json_string() {
  printf '"%s"' "$(printf '%s' "$1" | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g')"
}

# Writes the monitor password into redis_exporter's password file, so it never sits in the environment.
write_exporter_password() {
  password="$(acl_secret monitor-password)"
  case "$password" in
    *[[:cntrl:]]*)
      log "monitor-password contains a control character"
      exit 1
      ;;
  esac
  (
    umask 077
    printf '{%s: %s}\n' "$(json_string "$exporter_uri")" "$(json_string "$password")" \
      >"$exporter_password_file"
  )
}

run_server() {
  master="$(decide_master "$no_answer_attempts" "$self_wait_attempts")"
  set -- --save "" --appendonly no --maxmemory 48mb --maxmemory-policy allkeys-lru \
    --replica-announce-ip "$self"
  if [ "$master" != "self" ]; then
    set -- "$@" --replicaof "$master" 6379
  fi
  if [ -n "$tls_dir" ]; then
    set -- "$@" --port 0 --tls-port 6379 --unixsocket "$redis_socket" \
      --tls-cert-file "$tls_dir/tls.crt" --tls-key-file "$tls_dir/tls.key" --tls-ca-cert-file "$tls_dir/ca.crt" \
      --tls-auth-clients optional --tls-auth-clients-user CN --tls-replication yes
  fi
  if [ -n "$acl_dir" ]; then
    write_acl_conf
    set -- "$acl_conf" "$@"
  fi
  exec redis-server "$@"
}

# Usage: local_cli SECONDS ARGS... Runs redis-cli against the Redis in this pod.
local_cli() {
  limit="$1"
  shift
  if [ -n "$tls_dir" ]; then
    timeout "$limit" redis-cli -s "$redis_socket" "$@"
  else
    timeout "$limit" redis-cli -h 127.0.0.1 -p 6379 "$@"
  fi
}

local_redis() {
  local_cli 3 -t 2 --raw "$@" 2>/dev/null
}

# Prints the master the local Redis chose once it answers, so Sentinel never monitors a guess.
local_master() {
  attempt=1
  while [ "$attempt" -le "$local_wait_attempts" ]; do
    info="$(local_redis INFO replication || true)"
    case "$info" in
      *role:master*)
        echo "$self"
        return 0
        ;;
      *master_host:*)
        printf '%s\n' "$info" | sed -n 's/^master_host:\([^[:space:]]*\).*/\1/p'
        return 0
        ;;
    esac
    attempt=$((attempt + 1))
    sleep "$retry_seconds"
  done
  log "local Redis did not answer; asking peer Sentinels"
  master="$(decide_master 1 1 || echo "$bootstrap")"
  if [ "$master" = "self" ]; then
    master="$self"
  fi
  echo "$master"
}

sentinel_listener() {
  if [ -z "$tls_dir" ]; then
    echo 'port 26379'
    return 0
  fi
  printf '%s\n' \
    'port 0' \
    'tls-port 26379' \
    "unixsocket $sentinel_socket" \
    "tls-cert-file $tls_dir/tls.crt" \
    "tls-key-file $tls_dir/tls.key" \
    "tls-ca-cert-file $tls_dir/ca.crt" \
    'tls-auth-clients optional' \
    'tls-replication yes'
}

tls_checksum() {
  cat "$tls_dir/tls.crt" "$tls_dir/tls.key" "$tls_dir/ca.crt" | sha256sum | cut -d ' ' -f 1
}

# A foreground sleep would hold back the TERM trap until it ends.
pause() {
  sleep "$1" &
  wait "$!"
}

stop_sentinel() {
  kill -TERM "$sentinel_pid" 2>/dev/null || true
  wait "$sentinel_pid" || return "$?"
}

# Usage: accepted_other_files CHECKSUM. True when the mounted files differ from CHECKSUM and Redis accepted them.
accepted_other_files() {
  mounted="$(tls_checksum)"
  [ "$mounted" != "$1" ] && [ "$mounted" = "$(cat "$tls_accepted_file" 2>/dev/null)" ]
}

# Sentinel has no CONFIG command, so only a new process reads a new certificate, and broken files would keep
# it from starting. The old process therefore runs until Redis has accepted the new files. The new one starts
# from the config file that Sentinel keeps rewriting, with the current master and the known peers. Never
# returns: exits with Sentinel's status once Sentinel ends for another reason.
supervise_sentinel() {
  sentinel_pid=""
  # dash drops a signal that reaches a new child before it reset its traps, so a stop writes this file
  # first and the child looks for it, see
  # https://git.kernel.org/pub/scm/utils/dash/dash.git/tree/src/trap.c?h=v0.5.12#n94
  sentinel_stop_file="$sentinel_conf.stop"
  rm -f "$sentinel_stop_file"
  trap 'echo stopping >"$sentinel_stop_file" || true; status=0; stop_sentinel || status=$?; exit "$status"' TERM INT
  while :; do
    started_with="$(tls_checksum)"
    (
      [ ! -e "$sentinel_stop_file" ] || exit 143
      exec redis-sentinel "$sentinel_conf"
    ) &
    sentinel_pid="$!"
    until accepted_other_files "$started_with" &&
      pause "$((ordinal * sentinel_restart_step_seconds))" &&
      accepted_other_files "$started_with"; do
      pause "$tls_poll_seconds"
      if ! kill -0 "$sentinel_pid" 2>/dev/null; then
        status=0
        wait "$sentinel_pid" || status="$?"
        exit "$status"
      fi
    done
    log "the server certificate changed; restarting Sentinel"
    stop_sentinel || true
  done
}

run_sentinel() {
  master="$(local_master)"
  sentinel_listener >"$sentinel_conf"
  printf '%s\n' \
    'dir /tmp' \
    'sentinel resolve-hostnames yes' \
    'sentinel announce-hostnames yes' \
    "sentinel announce-ip $self" \
    "sentinel monitor $master_name $master 6379 2" \
    "sentinel down-after-milliseconds $master_name $down_after_ms" \
    "sentinel failover-timeout $master_name $failover_timeout_ms" \
    "sentinel parallel-syncs $master_name 1" \
    >>"$sentinel_conf"
  if [ -n "$acl_dir" ]; then
    printf '%s\n' \
      "sentinel auth-user $master_name sentinel" \
      "sentinel auth-pass $master_name $(acl_secret sentinel-password)" \
      >>"$sentinel_conf"
  fi
  if [ -n "$tls_dir" ]; then
    supervise_sentinel
  fi
  exec redis-sentinel "$sentinel_conf"
}

acl_checksum() {
  sha256sum "$acl_dir/users.acl" | cut -d ' ' -f 1
}

# Redis quotes the offending token in its errors, which may be a password; keep only file, line and reason.
redacted_acl_error() {
  printf '%s' "$1" | tr '\n' ' ' |
    sed -e "s|$acl_file|users.acl|g" -e "s/'[^']*'/'<redacted>'/g" -e 's/ WARNING: .*//'
}

as_reload_user() {
  REDISCLI_AUTH="$(cat "$acl_reload_token")" local_cli 5 -t 3 --no-auth-warning --user "$acl_reload_user" "$@" 2>&1 ||
    true
}

# Returns 0 when Redis loaded the file, 1 when it rejected it and kept the previous users, 2 when it did
# not answer or has not started yet. Sets reply to the redacted answer.
load_acl() {
  reply="redis has not created $acl_reload_token yet"
  [ -s "$acl_reload_token" ] || return 2
  write_acl_file
  answer="$(as_reload_user ACL LOAD)"
  reply="$(redacted_acl_error "$answer")"
  case "$answer" in
    OK) return 0 ;;
    ERR*) return 1 ;;
    *) return 2 ;;
  esac
}

# Makes the local Redis reread the certificate, key and CA after they changed. One CONFIG SET with all three
# swaps them together, and Redis keeps the previous ones when they do not fit. Open connections stay open.
poll_tls() {
  tls_sum="$(tls_checksum)"
  [ "$tls_sum" != "$tls_loaded" ] || return 0
  [ -s "$acl_reload_token" ] || return 0
  tls_answer="$(as_reload_user CONFIG SET tls-cert-file "$tls_dir/tls.crt" tls-key-file "$tls_dir/tls.key" \
    tls-ca-cert-file "$tls_dir/ca.crt" | tr '\n' ' ')"
  if [ "$tls_answer" = "OK " ]; then
    # The kubelet may have swapped the files after the checksum. The next poll loads them again.
    [ "$(tls_checksum)" = "$tls_sum" ] || return 0
    printf '%s\n' "$tls_sum" >"$tls_accepted_file.staged"
    mv "$tls_accepted_file.staged" "$tls_accepted_file"
    tls_loaded="$tls_sum"
    tls_failure=""
    log "loaded the server certificate, sha256 of the mounted files $(printf '%.12s' "$tls_sum")"
    return 0
  fi
  [ "$tls_answer" = "$tls_failure" ] ||
    log "server certificate not loaded, Redis keeps the previous one, retrying: $tls_answer"
  tls_failure="$tls_answer"
}

# Loads users.acl into the local Redis whenever the mounted Secret changes. The kubelet swaps the files of a
# Secret volume in place, unless it is mounted with subPath.
run_acl_reload() {
  if [ -z "$acl_dir" ]; then
    log "acl-reload needs REDIS_ACL_DIR"
    exit 2
  fi
  loaded=""
  attempted=""
  retry_at=0
  unanswered=""
  tls_loaded=""
  tls_failure=""
  polls=0
  while [ "$acl_poll_limit" = 0 ] || [ "$polls" -lt "$acl_poll_limit" ]; do
    polls=$((polls + 1))
    sum="$(acl_checksum)"
    now="$(date +%s)"
    if [ "$sum" != "$loaded" ] && { [ "$sum" != "$attempted" ] || [ "$now" -ge "$retry_at" ]; }; then
      status=0
      load_acl || status=$?
      case "$status" in
        0)
          loaded="$sum"
          unanswered=""
          log "loaded users.acl sha256 $(printf '%.12s' "$sum")"
          ;;
        1)
          attempted="$sum"
          retry_at=$((now + acl_retry_seconds))
          log "ACL LOAD rejected users.acl sha256 $(printf '%.12s' "$sum"), Redis keeps the previous users: $reply"
          ;;
        *)
          [ "$reply" = "$unanswered" ] || log "ACL LOAD not done, retrying: $reply"
          unanswered="$reply"
          ;;
      esac
    fi
    if [ -n "$tls_dir" ]; then
      poll_tls
    fi
    sleep "$acl_poll_seconds"
  done
}

case "${1:-}" in
  server) run_server ;;
  sentinel) run_sentinel ;;
  acl-reload) run_acl_reload ;;
  exporter-password) write_exporter_password ;;
  decide) decide_master "$no_answer_attempts" "$self_wait_attempts" ;;
  *)
    log "usage: redis-ha.sh server|sentinel|acl-reload|exporter-password|decide"
    exit 2
    ;;
esac
