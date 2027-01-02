#!/usr/bin/env bash
# Publish the baukit library crates to crates.io in dependency order.
#
# Crates already on the registry at the current version are skipped, so an
# interrupted run can simply be restarted. crates.io rate-limits new crate
# names to roughly one per ten minutes; a 429 makes this script wait until the
# time the registry names and then retry the same crate. A 5xx answer is retried
# up to PUBLISH_ATTEMPTS times.
#
# With BAUKIT_VERIFIED_CRATES set to a directory of `cargo package` output, each crate must
# have its package there and publishes with --no-verify, so the OIDC job compiles nothing.
set -euo pipefail

repo_root=$(git rev-parse --show-toplevel)
cd "$repo_root"

ORDER=(
  baukit-core baukit-events baukit-openapi baukit-trace baukit-sync
  baukit-config baukit-telemetry baukit-runtime baukit-credential-vault
  baukit-resilience baukit-http baukit-egress baukit-flags baukit-jobs baukit-audit baukit-archive-s3 baukit-ops baukit-auth baukit-erasure
  baukit-data-subject baukit-integrations baukit-ratelimit baukit-push baukit-suite baukit-mcp baukit-test baukit-sim
)

PUBLISH_ATTEMPTS=3
RETRY_BACKOFF_SECONDS=20

version=$(python3 -c "
import tomllib
print(tomllib.load(open('rust/Cargo.toml','rb'))['workspace']['package']['version'])
")

already_published() {
  cargo info "$1@$version" --registry crates-io >/dev/null 2>&1
}

# crates.io reports the retry time as an RFC 2822 date in the 429 body.
sleep_until_retry_time() {
  local log=$1 retry_at wait_for
  retry_at=$(sed -n 's/.*Please try again after \([^ ].*GMT\).*/\1/p' "$log" | head -n 1)
  if [[ -z "$retry_at" ]]; then
    wait_for=600
  else
    wait_for=$(( $(date -d "$retry_at" +%s) - $(date +%s) + 15 ))
    (( wait_for < 15 )) && wait_for=15
  fi
  # Trusted-publishing tokens live 30 minutes. Sleeping past that turns a
  # rate-limit wait into an opaque 403 on the next crate, so stop while the
  # already-published crates are still a clean prefix to resume from.
  if [[ -n "${TOKEN_DEADLINE:-}" ]] && (( $(date +%s) + wait_for >= TOKEN_DEADLINE )); then
    cat >&2 <<MSG
rate limited for ${wait_for}s, which outlasts the crates.io token.
Crates published so far are on the registry; re-run this job to resume.
MSG
    exit 75
  fi
  echo "rate limited; waiting ${wait_for}s" >&2
  sleep "$wait_for"
}

publish_args=()
if [[ -n "${BAUKIT_VERIFIED_CRATES:-}" ]]; then
  publish_args=(--no-verify)
fi

require_verified_package() {
  [[ -z "${BAUKIT_VERIFIED_CRATES:-}" ]] && return 0
  if [[ ! -f "$BAUKIT_VERIFIED_CRATES/$1-$version.crate" ]]; then
    echo "no verified package $1-$version.crate in $BAUKIT_VERIFIED_CRATES" >&2
    exit 1
  fi
}

log=$(mktemp)
clean_up() {
  trap '' HUP INT TERM
  rm -f "$log"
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

for crate in "${ORDER[@]}"; do
  if already_published "$crate"; then
    echo "== $crate $version already on crates.io, skipping"
    continue
  fi

  require_verified_package "$crate"
  attempt=1
  while true; do
    echo "== publishing $crate $version"
    if cargo publish "${publish_args[@]}" --manifest-path "rust/crates/$crate/Cargo.toml" 2>&1 | tee "$log"; then
      break
    fi
    if grep -q '429 Too Many Requests' "$log"; then
      sleep_until_retry_time "$log"
      continue
    fi
    if (( attempt < PUBLISH_ATTEMPTS )) && grep -Eq '\(status 5[0-9]{2} ' "$log"; then
      echo "crates.io answered with a server error; retrying $crate in $(( RETRY_BACKOFF_SECONDS * attempt ))s" >&2
      sleep $(( RETRY_BACKOFF_SECONDS * attempt ))
      attempt=$(( attempt + 1 ))
      # The registry can answer with an error after it stored the upload.
      if already_published "$crate"; then break; fi
      continue
    fi
    echo "publishing $crate failed; see the output above" >&2
    exit 1
  done
done

echo "all ${#ORDER[@]} crates published at $version"
