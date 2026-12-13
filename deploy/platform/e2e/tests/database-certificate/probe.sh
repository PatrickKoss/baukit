#!/bin/bash
# Logs in again and again as this tenant, as the other tenant and without the right proof, and prints
# one line per attempt. It names users and certificates by digest, never a key or a password.
set -u
own=e2e_cert_$TENANT
other=e2e_cert_$OTHER_TENANT
direct=postgres-cluster-rw.postgres
pooler=postgres-cluster-pooler-rw.postgres
table_altered=

# attempt NAME HOST USER DATABASE [SQL]: the caller's PG* variables decide how the login proves itself.
attempt() {
  local out
  if out=$(PGHOST=$2 PGUSER=$3 PGDATABASE=$4 psql -XtAq -v ON_ERROR_STOP=1 -c "${5:-select current_user}" 2>&1); then
    echo "$1 ok"
  else
    echo "$1 refused: $(printf '%s' "$out" | tr '\n' ' ')"
  fi
}
# with_certificate DIR COMMAND...
with_certificate() {
  local dir=$1
  shift
  PGSSLCERT=$dir/tls.crt PGSSLKEY=$dir/tls.key "$@"
}
# take FROM TO: one version of the pair, with a key that libpq accepts.
take() {
  local version
  version=$(readlink "$1/..data")
  mkdir -p "$2"
  cat "$1/tls.crt" >"$2/tls.crt" && (umask 077 && cat "$1/tls.key" >"$2/tls.key") && [ "$version" = "$(readlink "$1/..data")" ]
}

take /certificate /tmp/first
take /foreign /tmp/foreign
until with_certificate /tmp/first attempt 'start' "$direct" "${own}_direct" "$own" | grep -Fx 'start ok'; do sleep 2; done
role_password=$(head -c 18 /dev/urandom | base64 | tr -d '+/=')
with_certificate /tmp/first attempt 'own password set' "$direct" "${own}_direct" "$own" "alter role ${own}_direct password '$role_password'"
with_certificate /tmp/first attempt 'table created' "$direct" "${own}_direct" "$own" "set role $own; create table made_by_direct (id int)"

while true; do
  take /certificate /tmp/now || continue
  digest=$(sha256sum </tmp/now/tls.crt | cut -c1-12)
  with_certificate /tmp/now attempt "certificate $digest" "$direct" "${own}_direct" "$own"
  with_certificate /tmp/first attempt 'first certificate' "$direct" "${own}_direct" "$own"
  with_certificate /tmp/now attempt 'other user' "$direct" "${other}_direct" "$other"
  with_certificate /tmp/now attempt 'other database' "$direct" "${own}_direct" "$other"
  with_certificate /tmp/foreign attempt 'other CA' "$direct" "${own}_direct" "$own"
  PGPASSWORD=$role_password attempt 'password over TLS' "$direct" "${own}_direct" "$own"
  PGPASSWORD=$role_password PGSSLMODE=disable attempt 'password without TLS' "$direct" "${own}_direct" "$own"
  PGPASSWORD=$role_password attempt 'password through the pooler' "$pooler" "${own}_direct" "$own"
  login=$(cat /password/username)
  PGPASSWORD=$(cat /password/password) attempt 'password login direct' "$direct" "$login" "$own"
  PGPASSWORD=$(cat /password/password) attempt 'password login pooled' "$pooler" "$login" "$own"
  if [ -z "$table_altered" ]; then
    table_altered=yes
    PGPASSWORD=$(cat /password/password) attempt 'table altered' "$direct" "$login" "$own" "set role $own; alter table made_by_direct add column by_password int"
  fi
  sleep 1
done
