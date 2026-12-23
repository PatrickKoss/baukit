#!/bin/sh
# Proves with Apalache that the IndInv of each model under models/ is inductive, so its safety
# invariants hold for traces of any length at the constants of its CInit. It does nothing until a
# model declares IndInv; then it installs the pinned Apalache jar into .tools/bin on first use.
# A model that declares IndInv must also define
#   CInit            the constants, as in <Name>.cfg
#   IndInit          every typed state that satisfies IndInv
#   Safety           the invariants of <Name>.cfg
#   IndInitIsEmpty   a predicate some IndInit state violates, so the proof is not about no states
# and the script checks Init => IndInv, IndInv /\ Next => IndInv', IndInv => Safety, and that
# Apalache finds an IndInit state that violates IndInitIsEmpty.
# Usage: sh scripts/models-inductive.sh [Name ...]
set -eu

repository_root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
models=${MODELS_DIR:-$repository_root/models}
tools=${MODELS_TOOLS_DIR:-$repository_root/.tools}
apalache_version=0.63.0
apalache_sha256=a756e96af249bf33cd7629667a49472cb26ac8227c48583da139b414834d59df
apalache_url=https://github.com/apalache-mc/apalache/releases/download/v$apalache_version/apalache-$apalache_version.tgz
jar=${APALACHE_JAR:-$tools/bin/apalache-$apalache_version.jar}
violation_exit=12

defines() {
  grep -q "^$2 ==" "$1"
}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d ' ' -f 1
  else
    shasum -a 256 "$1" | cut -d ' ' -f 1
  fi
}

install_apalache() {
  [ -f "$jar" ] && return 0
  download="$scratch/apalache"
  mkdir "$download"
  curl --fail --silent --show-error --location --retry 3 --retry-all-errors \
    --output "$download/apalache.tgz" "$apalache_url"
  actual=$(sha256_of "$download/apalache.tgz")
  if [ "$actual" != "$apalache_sha256" ]; then
    echo "models-inductive: apalache $apalache_version has sha256 $actual, expected $apalache_sha256" >&2
    exit 1
  fi
  tar -xzf "$download/apalache.tgz" -C "$download" "apalache-$apalache_version/lib/apalache.jar"
  mkdir -p "$(dirname -- "$jar")"
  mv "$download/apalache-$apalache_version/lib/apalache.jar" "$jar"
}

scratch=
prepare() {
  [ -z "$scratch" ] || return 0
  scratch=$(mktemp -d)
  clean_up() {
    trap '' HUP INT TERM
    rm -rf "$scratch"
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
  install_apalache
}
failures=0
checked=0
passed=0

check() {
  spec=$1
  label=$2
  expect=$3
  shift 3
  log="$scratch/$spec-$label.log"
  status=0
  (
    cd "$models/$spec"
    java -Xmx"${APALACHE_HEAP:-4g}" -jar "$jar" check --out-dir="$scratch/out" --cinit=CInit "$@" "$spec.tla"
  ) >"$log" 2>&1 || status=$?
  if [ "$expect" = pass ] && [ "$status" -eq 0 ]; then
    printf 'ok    %s %s\n' "$spec" "$label"
    passed=$((passed + 1))
  elif [ "$expect" = violation ] && [ "$status" -eq "$violation_exit" ]; then
    printf 'ok    %s %s (expected counterexample)\n' "$spec" "$label"
    passed=$((passed + 1))
  else
    printf 'FAIL  %s %s expected %s, apalache exited %s\n' "$spec" "$label" "$expect" "$status"
    tail -n 40 "$log"
    failures=$((failures + 1))
  fi
}

check_model() {
  spec=$1
  file="$models/$spec/$spec.tla"
  if [ ! -f "$file" ] || ! defines "$file" IndInv; then
    printf 'FAIL  %s: %s defines no IndInv\n' "$spec" "$file"
    failures=$((failures + 1))
    return
  fi
  prepare
  checked=$((checked + 1))
  check "$spec" initiation pass --init=Init --inv=IndInv --length=0
  check "$spec" consecution pass --init=IndInit --next=Next --inv=IndInv --length=1
  check "$spec" safety pass --init=IndInit --inv=Safety --length=0
  check "$spec" non-empty violation --init=IndInit --inv=IndInitIsEmpty --length=0
}

if [ "$#" -gt 0 ]; then
  for spec in "$@"; do
    check_model "$spec"
  done
else
  for dir in "$models"/*/; do
    name=$(basename "$dir")
    if [ -f "$dir/$name.tla" ] && defines "$dir/$name.tla" IndInv; then
      check_model "$name"
    fi
  done
fi
if [ "$checked" -eq 0 ] && [ "$failures" -eq 0 ]; then
  echo "models-inductive: no model under models/ declares IndInv"
fi
if [ -n "${BAUKIT_GATE_COUNTS:-}" ]; then
  echo "checked $passed inductive proofs" >>"$BAUKIT_GATE_COUNTS"
fi

[ "$failures" -eq 0 ]
