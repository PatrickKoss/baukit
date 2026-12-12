//! Keyed hashes of subjects and idempotency keys. Stores keep hashes, never the values.

use std::sync::Arc;

use aws_lc_rs::hmac;
use baukit_config::Secret;

use crate::ErasureError;

const MIN_HASH_KEY_BYTES: usize = 32;
pub(crate) const SUBJECT_DOMAIN: &[u8] = b"erasure-subject\0";
pub(crate) const KEY_DOMAIN: &[u8] = b"erasure-key\0";
pub(crate) const OPERATOR_KEY_DOMAIN: &[u8] = b"erasure-operator-key\0";

/// The current hash key and the keys retired by a rotation.
#[derive(Clone)]
pub(crate) struct KeyRing {
    current: Arc<Secret<String>>,
    retired: Arc<[Secret<String>]>,
}

impl KeyRing {
    pub(crate) fn new(
        current: Secret<String>,
        retired: Vec<Secret<String>>,
    ) -> Result<Self, ErasureError> {
        if std::iter::once(&current)
            .chain(&retired)
            .any(|key| key.expose().len() < MIN_HASH_KEY_BYTES)
        {
            return Err(ErasureError::Configuration);
        }
        Ok(Self {
            current: Arc::new(current),
            retired: Arc::from(retired),
        })
    }

    pub(crate) fn hash(&self, domain: &[u8], input: &str) -> Vec<u8> {
        keyed_hash(&self.current, domain, input)
    }

    pub(crate) fn retired_hashes(&self, domain: &[u8], input: &str) -> Vec<Vec<u8>> {
        self.retired
            .iter()
            .map(|key| keyed_hash(key, domain, input))
            .collect()
    }

    /// The current hash first, then one per retired key.
    pub(crate) fn hashes(&self, domain: &[u8], input: &str) -> Vec<Vec<u8>> {
        std::iter::once(self.hash(domain, input))
            .chain(self.retired_hashes(domain, input))
            .collect()
    }
}

fn keyed_hash(secret: &Secret<String>, domain: &[u8], input: &str) -> Vec<u8> {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.expose().as_bytes());
    let mut context = hmac::Context::with_key(&key);
    context.update(domain);
    context.update(input.as_bytes());
    context.sign().as_ref().to_vec()
}
