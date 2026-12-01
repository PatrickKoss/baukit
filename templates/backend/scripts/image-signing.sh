# shellcheck shell=bash
# Sourced by release.sh and promote.sh. Signs, attests and verifies images with the product cosign key.
# CI passes the key in COSIGN_PRIVATE_KEY and its password in COSIGN_PASSWORD. Set COSIGN_KEY to a
# key reference (a path or env://NAME) to sign from elsewhere.

signing_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
signing_config="$signing_root/deploy/cosign-signing-config.json"
signing_public_key=${COSIGN_PUBLIC_KEY:-"$signing_root/deploy/cosign.pub"}
signing_key=${COSIGN_KEY:-env://COSIGN_PRIVATE_KEY}
dry_run=${dry_run:-false}

# Prints the command in a dry run, runs it otherwise.
run() {
  if [[ $dry_run == true ]]; then
    printf '+ %s\n' "$*" >&2
    return 0
  fi
  "$@"
}

require_verification_key() {
  [[ -r $signing_public_key ]] || {
    printf 'missing %s; commit the public half of the product cosign key\n' "$signing_public_key" >&2
    return 2
  }
}

require_signing_key() {
  require_verification_key || return
  if [[ $signing_key == env://COSIGN_PRIVATE_KEY && -z ${COSIGN_PRIVATE_KEY:-} ]]; then
    printf 'COSIGN_PRIVATE_KEY is empty; set it from the release environment or set COSIGN_KEY\n' >&2
    return 2
  fi
  [[ -n ${COSIGN_PASSWORD+set} ]] || {
    printf 'COSIGN_PASSWORD is unset\n' >&2
    return 2
  }
}

image_digest() {
  if [[ $dry_run == true ]]; then
    printf 'sha256:%s\n' "$(printf %s "$1" | sha256sum | cut -c1-64)"
    return
  fi
  docker buildx imagetools inspect "$1" --format '{% raw %}{{.Manifest.Digest}}{% endraw %}'
}

# Fails unless the image carries a signature from the product key.
verify_image() {
  run cosign verify --key "$signing_public_key" --insecure-ignore-tlog=true "$1" >/dev/null
}

# Signs <repository>:<tag> by digest and prints the GitOps pin <tag>@<digest>.
sign_image() {
  local image=$1 digest
  digest=$(image_digest "$image")
  [[ $digest =~ ^sha256:[0-9a-f]{64}$ ]] || {
    printf 'could not resolve the digest of %s\n' "$image" >&2
    return 2
  }
  run cosign sign --yes --key "$signing_key" --signing-config "$signing_config" \
    "${image%:*}@${digest}" >&2
  verify_image "${image%:*}@${digest}"
  printf '%s@%s\n' "${image##*:}" "$digest"
}

# Prints the package URL of <repository>@<digest> for the VEX statements.
image_purl() {
  local repository=${1%@*} digest=${1#*@}
  printf 'pkg:oci/%s@%s?repository_url=%s\n' "${repository##*/}" "${digest/:/%3A}" "$repository"
}

# Prints the URL of the source repository the release builds from.
source_repository() {
  if [[ -n ${GITHUB_SERVER_URL:-} && -n ${GITHUB_REPOSITORY:-} ]]; then
    printf '%s/%s\n' "$GITHUB_SERVER_URL" "$GITHUB_REPOSITORY"
    return
  fi
  git -C "$signing_root" remote get-url origin 2>/dev/null || printf 'file://%s\n' "$signing_root"
}

# Attaches a CycloneDX SBOM, an OpenVEX document of the accepted advisories and a SLSA v1
# provenance predicate to <repository>@<digest>, signed with the product key. <process> names the
# Dockerfile target. Writes the three files into <directory>.
attest_image() {
  local reference=$1 directory=$2 process=$3 name sbom vex provenance
  name=${reference%@*}
  name=${name##*/}
  sbom="$directory/$name.cdx.json"
  vex="$directory/$name.openvex.json"
  provenance="$directory/$name.slsa.json"
  local vex_sources=(--osv "$signing_root/osv-scanner.toml")
  [[ ! -f $signing_root/backend/deny.toml ]] || vex_sources+=(--deny "$signing_root/backend/deny.toml")
  run trivy image --quiet --format cyclonedx --output "$sbom" "$reference"
  python3 "$signing_root/scripts/generate-vex.py" "${vex_sources[@]}" \
    --product "$(image_purl "$reference")" --author "${app:-product} release" --output "$vex"
  python3 "$signing_root/scripts/generate-provenance.py" --image "$reference" --process "$process" \
    --repository "$(source_repository)" --commit "$(git -C "$signing_root" rev-parse HEAD)" \
    --output "$provenance"
  run cosign attest --yes --key "$signing_key" --signing-config "$signing_config" \
    --type cyclonedx --predicate "$sbom" "$reference" >&2
  run cosign attest --yes --key "$signing_key" --signing-config "$signing_config" \
    --type openvex --predicate "$vex" "$reference" >&2
  run cosign attest --yes --key "$signing_key" --signing-config "$signing_config" \
    --type slsaprovenance1 --predicate "$provenance" "$reference" >&2
  local type
  for type in cyclonedx openvex slsaprovenance1; do
    run cosign verify-attestation --key "$signing_public_key" --insecure-ignore-tlog=true \
      --type "$type" "$reference" >/dev/null
  done
}
