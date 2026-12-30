#!/usr/bin/env bash
# Usage: android-apksim-wifi.sh CONTAINER IMAGE [DOCKER_OPTION...]
# Gives a running container without a network an interface that leads nowhere. apksim shows the app
# the interfaces of its container, so without one the phone is offline.
set -euo pipefail

[[ $# -ge 2 ]] || { echo "usage: $0 CONTAINER IMAGE [DOCKER_OPTION...]" >&2; exit 2; }
container="$1" image="$2"
shift 2

docker run --rm --name "$container-wifi" --network "container:$container" --user 0:0 \
  --cap-drop ALL --cap-add NET_ADMIN --security-opt no-new-privileges \
  --cpus 1 --memory 64m --memory-swap 64m --pids-limit 32 \
  "$@" --entrypoint sh "$image" -ec '
    ip link add eth0 type veth peer name wifi-peer
    ip link set wifi-peer up
    ip link set eth0 up
    ip address add 192.0.2.1/32 dev eth0
  '
