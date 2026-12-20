#!/bin/sh
set -eu

if [ $# -eq 0 ]; then
  echo "usage: with-loopback-network.sh COMMAND [ARGUMENT ...]" >&2
  exit 64
fi

if unshare --user --map-root-user --net --pid --fork --mount-proc --kill-child true 2>/dev/null; then
  exec unshare --user --map-root-user --net --pid --fork --mount-proc --kill-child sh -c '
    set -e
    ip link set lo up
    if ! ip link add online0 type veth peer name online1; then
      echo "with-loopback-network.sh: the kernel cannot create a veth interface; load the veth module" >&2
      exit 69
    fi
    ip link set online0 addrgenmode none
    ip link set online1 addrgenmode none
    ip link set online1 up
    ip link set online0 up
    ip address add 192.0.2.1/32 dev online0
    ip route add default dev online0
    ip route add unreachable 0.0.0.0/1
    ip route add unreachable 128.0.0.0/1
    exec "$@"
  ' with-loopback-network "$@"
fi

if ! unshare --user --map-root-user --net true 2>/dev/null; then
  echo "with-loopback-network.sh: unprivileged user and network namespaces are unavailable" >&2
  exit 69
fi

exec unshare --user --map-root-user --net sh -c '
  set -e
  ip link set lo up
  if ! ip link add online0 type veth peer name online1; then
    echo "with-loopback-network.sh: the kernel cannot create a veth interface; load the veth module" >&2
    exit 69
  fi
  ip link set online0 addrgenmode none
  ip link set online1 addrgenmode none
  ip link set online1 up
  ip link set online0 up
  ip address add 192.0.2.1/32 dev online0
  ip route add default dev online0
  ip route add unreachable 0.0.0.0/1
  ip route add unreachable 128.0.0.0/1
  exec "$@"
' with-loopback-network "$@"
