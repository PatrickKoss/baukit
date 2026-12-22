#!/usr/bin/env python3
"""Prove with Z3 that only AllowPrivate and operator endpoints reach private address space.

S-02: egress address policy.

fixtures/egress/generated-v1.json holds the address tables of baukit-egress, written by the
crate itself. This script rebuilds AddressPolicy::permits over those tables as bit-vector
formulas and asks Z3 for an address that PublicOnly, PublicHttp, AllowLoopback or a tenant
OnlyEndpoint permits inside a private, shared, link-local or cloud metadata range. The ranges
below come from RFC 1918, RFC 6598, RFC 3927, RFC 4193 and RFC 4291, not from the crate, so a
table that drops a range is sat. IPv4-mapped and NAT64 addresses are checked through the IPv4
address they carry.

Guards: rust/crates/baukit-egress/src/policy.rs
Mutant: rust/crates/baukit-egress/src/policy.rs: `(100, 64, 0, 0), 10)` -> `(100, 64, 0, 0), 11)`
Synced: c8142edd7d763f8a5c7b2fda9d6c9cea47b09151
"""

from __future__ import annotations

import ipaddress
import json
import sys
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path

import z3

ROOT = Path(__file__).resolve().parents[4]
TABLES = ROOT / "fixtures/egress/generated-v1.json"
IPV4_BITS = 32
IPV6_BITS = 128
IPV4 = 4
IPV6 = 6
MAPPED_PREFIX = ipaddress.ip_network("::ffff:0:0/96")
LOOPBACK_V4 = ipaddress.ip_network("127.0.0.0/8")
LOOPBACK_V6 = ipaddress.ip_network("::1/128")
FORBIDDEN_V4 = {
    "private 10.0.0.0/8": "10.0.0.0/8",
    "private 172.16.0.0/12": "172.16.0.0/12",
    "private 192.168.0.0/16": "192.168.0.0/16",
    "shared 100.64.0.0/10": "100.64.0.0/10",
    "link-local 169.254.0.0/16": "169.254.0.0/16",
    "Alibaba metadata 100.100.100.200": "100.100.100.200/32",
    "Azure WireServer 168.63.129.16": "168.63.129.16/32",
}
FORBIDDEN_V6 = {
    "unique local fc00::/7": "fc00::/7",
    "link-local fe80::/10": "fe80::/10",
}


@dataclass(frozen=True)
class Tables:
    non_public_v4: list[ipaddress.IPv4Network]
    global_unicast: ipaddress.IPv6Network
    nat64: ipaddress.IPv6Network
    non_public_global_unicast: list[ipaddress.IPv6Network]
    metadata: list[ipaddress.IPv4Address | ipaddress.IPv6Address]


def load(path: Path) -> Tables:
    data = json.loads(path.read_text())

    def net(entry: list) -> ipaddress.IPv4Network | ipaddress.IPv6Network:
        return ipaddress.ip_network(f"{entry[0]}/{entry[1]}")

    return Tables(
        non_public_v4=[net(entry) for entry in data["nonPublicIpv4"]],
        global_unicast=net(data["globalUnicast"]),
        nat64=net(data["nat64WellKnown"]),
        non_public_global_unicast=[net(entry) for entry in data["nonPublicGlobalUnicast"]],
        metadata=[ipaddress.ip_address(value) for value in data["cloudMetadataAddresses"]],
    )


def inside(
    address: z3.BitVecRef, network: ipaddress.IPv4Network | ipaddress.IPv6Network
) -> z3.BoolRef:
    bits = address.size()
    if network.prefixlen == 0:
        return z3.BoolVal(True)
    high = bits - 1
    low = bits - network.prefixlen
    expected = int(network.network_address) >> low
    return z3.Extract(high, low, address) == z3.BitVecVal(expected, network.prefixlen)


def low_ipv4(address: z3.BitVecRef) -> z3.BitVecRef:
    return z3.Extract(IPV4_BITS - 1, 0, address)


def public_v4(tables: Tables, address: z3.BitVecRef) -> z3.BoolRef:
    return z3.Not(z3.Or([inside(address, network) for network in tables.non_public_v4]))


def public_v6(tables: Tables, address: z3.BitVecRef) -> z3.BoolRef:
    """is_public_ipv6: mapped and NAT64 addresses by their IPv4 address, else global unicast."""
    mapped = inside(address, MAPPED_PREFIX)
    nat64 = inside(address, tables.nat64)
    native = z3.And(
        inside(address, tables.global_unicast),
        z3.Not(z3.Or([inside(address, block) for block in tables.non_public_global_unicast])),
    )
    return z3.If(
        mapped,
        public_v4(tables, low_ipv4(address)),
        z3.If(nat64, public_v4(tables, low_ipv4(address)), native),
    )


def metadata_v4(tables: Tables, address: z3.BitVecRef) -> z3.BoolRef:
    return z3.Or(
        [address == int(value) for value in tables.metadata if value.version == IPV4]
        or [z3.BoolVal(False)]
    )


def metadata_v6(tables: Tables, address: z3.BitVecRef) -> z3.BoolRef:
    """to_canonical turns a mapped address into IPv4 before the metadata check."""
    native = z3.Or(
        [address == int(value) for value in tables.metadata if value.version == IPV6]
        or [z3.BoolVal(False)]
    )
    return z3.If(inside(address, MAPPED_PREFIX), metadata_v4(tables, low_ipv4(address)), native)


@dataclass(frozen=True)
class Policy:
    name: str
    extra_v4: Callable[[z3.BitVecRef], z3.BoolRef]
    extra_v6: Callable[[z3.BitVecRef], z3.BoolRef]


def no_extra(_: z3.BitVecRef) -> z3.BoolRef:
    return z3.BoolVal(False)


def loopback_v6(address: z3.BitVecRef) -> z3.BoolRef:
    return z3.Or(
        inside(address, LOOPBACK_V6),
        z3.And(inside(address, MAPPED_PREFIX), inside(low_ipv4(address), LOOPBACK_V4)),
    )


POLICIES = [
    Policy("PublicOnly", no_extra, no_extra),
    Policy("PublicHttp", no_extra, no_extra),
    Policy("tenant OnlyEndpoint", no_extra, no_extra),
    Policy("AllowLoopback", lambda address: inside(address, LOOPBACK_V4), loopback_v6),
]


def permits_v4(tables: Tables, policy: Policy, address: z3.BitVecRef) -> z3.BoolRef:
    return z3.And(
        z3.Not(metadata_v4(tables, address)),
        z3.Or(public_v4(tables, address), policy.extra_v4(address)),
    )


def permits_v6(tables: Tables, policy: Policy, address: z3.BitVecRef) -> z3.BoolRef:
    return z3.And(
        z3.Not(metadata_v6(tables, address)),
        z3.Or(public_v6(tables, address), policy.extra_v6(address)),
    )


def carried_ipv4(tables: Tables, address: z3.BitVecRef) -> z3.BoolRef:
    return z3.Or(inside(address, MAPPED_PREFIX), inside(address, tables.nat64))


def witness(constraint: z3.BoolRef, address: z3.BitVecRef, version: int) -> str | None:
    solver = z3.Solver()
    solver.add(constraint)
    if solver.check() != z3.sat:
        return None
    value = solver.model().eval(address, model_completion=True).as_long()
    return str(ipaddress.IPv4Address(value) if version == IPV4 else ipaddress.IPv6Address(value))


def findings(tables: Tables) -> list[str]:
    found = []
    v4 = z3.BitVec("v4", IPV4_BITS)
    v6 = z3.BitVec("v6", IPV6_BITS)
    for policy in POLICIES:
        for label, cidr in FORBIDDEN_V4.items():
            network = ipaddress.ip_network(cidr)
            hit = witness(z3.And(permits_v4(tables, policy, v4), inside(v4, network)), v4, IPV4)
            carried = witness(
                z3.And(
                    permits_v6(tables, policy, v6),
                    carried_ipv4(tables, v6),
                    inside(low_ipv4(v6), network),
                ),
                v6,
                IPV6,
            )
            found += [
                f"{policy.name} permits {address} in {label}"
                for address in (hit, carried)
                if address
            ]
        for label, cidr in FORBIDDEN_V6.items():
            hit = witness(
                z3.And(permits_v6(tables, policy, v6), inside(v6, ipaddress.ip_network(cidr))),
                v6,
                IPV6,
            )
            found += [f"{policy.name} permits {hit} in {label}"] if hit else []
    return found


def main(argv: list[str] | None = None) -> int:
    arguments = sys.argv[1:] if argv is None else argv
    path = Path(arguments[0]) if arguments else TABLES
    found = findings(load(path))
    for finding in found:
        print(f"egress-smt: sat {finding}", file=sys.stderr)
    if found:
        return 1
    print("egress-smt: no policy without AllowPrivate reaches a private or metadata address")
    return 0


if __name__ == "__main__":
    sys.exit(main())
