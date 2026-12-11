//! Writes the address tables of `policy.rs` to `fixtures/egress/generated-v1.json`, where
//! `deploy/platform/lint/policy-smt/egress.py` proves with Z3 that no policy but
//! `AllowPrivate` and an operator-internal endpoint reaches private address space.
//!
//! Regenerate with `BAUKIT_UPDATE_FIXTURES=1 cargo test -p baukit-egress --lib policy::export`.

use std::net::IpAddr;

use serde_json::{Value, json};

use super::{
    ALLOWLISTABLE_NETWORKS, CLOUD_METADATA_ADDRESSES, GLOBAL_UNICAST, NAT64_WELL_KNOWN,
    NON_PUBLIC_GLOBAL_UNICAST, NON_PUBLIC_IPV4,
};

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../fixtures/egress/generated-v1.json"
);

fn network(address: impl Into<IpAddr>, prefix: u32) -> Value {
    json!([address.into().to_string(), prefix])
}

fn tables() -> Value {
    json!({
        "schema": 1,
        "source": "rust/crates/baukit-egress/src/policy.rs",
        "nonPublicIpv4": NON_PUBLIC_IPV4
            .iter()
            .map(|&(address, prefix)| network(address, prefix))
            .collect::<Vec<_>>(),
        "globalUnicast": network(GLOBAL_UNICAST.0, GLOBAL_UNICAST.1),
        "nat64WellKnown": network(NAT64_WELL_KNOWN.0, NAT64_WELL_KNOWN.1),
        "nonPublicGlobalUnicast": NON_PUBLIC_GLOBAL_UNICAST
            .iter()
            .map(|&(address, prefix)| network(address, prefix))
            .collect::<Vec<_>>(),
        "allowlistableNetworks": ALLOWLISTABLE_NETWORKS
            .iter()
            .map(|range| network(range.network(), u32::from(range.prefix())))
            .collect::<Vec<_>>(),
        "cloudMetadataAddresses": CLOUD_METADATA_ADDRESSES
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
    })
}

#[test]
fn generated_vectors_match_the_policy_tables() {
    let rendered = serde_json::to_string_pretty(&tables()).expect("tables serialize") + "\n";
    if std::env::var_os("BAUKIT_UPDATE_FIXTURES").is_some() {
        std::fs::write(FIXTURE, &rendered).expect("write the fixture");
        return;
    }
    let committed = std::fs::read_to_string(FIXTURE).expect("read the fixture");
    assert_eq!(
        committed, rendered,
        "regenerate with BAUKIT_UPDATE_FIXTURES=1 cargo test -p baukit-egress --lib policy::export"
    );
}
