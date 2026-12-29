#!/usr/bin/env bash
# The image of the Android engine apksim: the pinned apksim with adb, grpcio and Maestro. Its tag
# is a hash of the pins, so a checkout with other pins never runs an old image.
set -euo pipefail

scripts="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
dockerfile="$scripts/apksim.Dockerfile"

base_image() { sed -n 's/^FROM //p' "$dockerfile"; }

maestro_pin() { bash "$scripts/install-maestro.sh" "$1"; }

image_name() {
  local maestro key
  maestro="$(maestro_pin version) $(maestro_pin sha256)"
  key="$({ cat "$dockerfile"; echo "$maestro"; } | sha256sum | cut -c1-12)"
  echo "baukit-apksim:$key"
}

build_image() {
  local name version sha256
  name="$(image_name)"
  version="$(maestro_pin version)"
  sha256="$(maestro_pin sha256)"
  docker buildx build --load --tag "$name" --build-arg "MAESTRO_VERSION=$version" \
    --build-arg "MAESTRO_SHA256=$sha256" - <"$dockerfile"
  echo "$name"
}

case "${1:-}" in
  version) base_image | sed 's/^[^:]*://; s/@.*//' ;;
  base) base_image ;;
  name) image_name ;;
  build) build_image ;;
  require)
    name="$(image_name)"
    docker image inspect "$name" >/dev/null 2>&1 || {
      echo "qa: docker has no image $name; build it with 'bash $scripts/android-apksim-image.sh build'" >&2
      exit 1
    }
    echo "$name"
    ;;
  *) echo "usage: $0 version|base|name|build|require" >&2; exit 2 ;;
esac
