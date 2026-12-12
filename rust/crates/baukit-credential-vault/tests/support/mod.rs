use base64::{Engine as _, engine::general_purpose::STANDARD};
use baukit_config::{LiveSecret, Secret};
use baukit_core::clock::Timestamp;
use baukit_credential_vault::managed::{RingName, RootKey};

pub const RING: &str = "credentials";
pub const HOUR: i64 = 60 * 60;
pub const DAY: i64 = 24 * HOUR;
const START: i64 = 1_800_000_000;

pub fn ring() -> RingName {
    RingName::new(RING).expect("ring name")
}

pub fn secret(byte: u8) -> LiveSecret {
    LiveSecret::fixed(Secret::new(STANDARD.encode([byte; 32])))
}

pub fn root(byte: u8) -> RootKey {
    RootKey::new(secret(byte))
}

pub fn at(seconds: i64) -> Timestamp {
    Timestamp::from_second(START + seconds).expect("timestamp")
}
