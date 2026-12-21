use baukit_core::clock::{Clock, SystemClock};
use baukit_resilience::startup::ErrorChain;
use std::{future::Future, sync::Arc, time::Duration};

use aws_lc_rs::signature;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use baukit_egress::GuardedClient;
use reqwest::Url;
use serde::Deserialize;
use serde_json::Value;

use super::{VerificationError, shared_error::repeat};
use crate::key_flight::{FetchPolicy, FetchSet, KeyFlights, Miss};
use crate::oidc_http::{self, Document};
use crate::{OidcConfig, SigningAlgorithm};

const OIDC_SOURCE: &str = "oidc";
/// Time for the name lookup, which the request timeout does not cover, and for
/// handing the answer to the lookups that wait.
const FETCH_MARGIN: Duration = Duration::from_secs(5);

/// Fetches the provider's current key set.
pub(crate) trait FetchKeys: Send + Sync + 'static {
    fn fetch(&self) -> impl Future<Output = Result<JwkSet, VerificationError>> + Send;
}

#[derive(Clone)]
pub(crate) enum KeySource {
    Http(Arc<HttpKeySource>),
    Static(Arc<JwkSet>),
}

pub(crate) struct HttpKeySource {
    pub(crate) client: GuardedClient,
    pub(crate) jwks_uri: Url,
}

impl FetchKeys for KeySource {
    async fn fetch(&self) -> Result<JwkSet, VerificationError> {
        match self {
            Self::Http(http) => {
                oidc_http::get_json(&http.client, http.jwks_uri.clone(), Document::Jwks).await
            }
            Self::Static(set) => Ok(JwkSet::clone(set)),
        }
    }
}

impl std::fmt::Debug for KeySource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Http(http) => http.jwks_uri.fmt(formatter),
            Self::Static(_) => formatter.write_str("static"),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct JwksPolicy {
    pub(crate) ttl: Duration,
    pub(crate) cooldown: Duration,
    pub(crate) stale_grace: Duration,
    pub(crate) wait_limit: Duration,
}

impl JwksPolicy {
    pub(crate) fn from_config(config: &OidcConfig) -> Self {
        Self {
            ttl: config.cache_ttl,
            cooldown: config.jwks_refresh_cooldown.min(config.cache_ttl),
            stale_grace: config.jwks_stale_grace,
            wait_limit: config.request_timeout.saturating_add(FETCH_MARGIN),
        }
    }
}

/// The key sets of one provider, as [`KeyFlights`] shares them.
struct ProviderKeys<S>(S);

impl<S: FetchKeys> FetchSet for ProviderKeys<S> {
    type Set = JwkSet;
    type Failure = Arc<VerificationError>;

    async fn fetch(&self) -> Result<JwkSet, Self::Failure> {
        self.0.fetch().await.map_err(|error| {
            tracing::warn!(error = %ErrorChain(&error), "JWKS fetch failed");
            Arc::new(error)
        })
    }

    fn has_key(set: &JwkSet, key_id: &str) -> bool {
        set.find(key_id).is_some()
    }
}

/// The last fetched key set with single-flight refreshes.
///
/// A key within the TTL never waits on a fetch. An unknown `kid` joins the
/// running fetch, or starts one at most once per cooldown across all kids. After
/// the TTL one lookup waits for the refresh, and a failed refresh keeps serving
/// the stale set until the grace runs out.
pub(crate) struct JwksCache<S: FetchKeys, C = SystemClock> {
    flights: KeyFlights<ProviderKeys<S>, C>,
}

impl<S: FetchKeys> JwksCache<S> {
    pub(crate) fn new(source: S, policy: JwksPolicy) -> Self {
        Self::with_clock(source, policy, SystemClock)
    }
}

impl<S: FetchKeys, C: Clock> JwksCache<S, C> {
    pub(crate) fn with_clock(source: S, policy: JwksPolicy, clock: C) -> Self {
        let policy = FetchPolicy {
            fresh_for: policy.ttl,
            stale_for: policy.stale_grace,
            cooldown: policy.cooldown,
            wait_limit: policy.wait_limit,
            known_ids_start_cooldown: true,
            refresh_in_background: false,
        };
        Self {
            flights: KeyFlights::new(ProviderKeys(source), policy, OIDC_SOURCE, clock),
        }
    }

    pub(crate) fn source(&self) -> &S {
        &self.flights.source().0
    }

    pub(crate) async fn key_for(&self, key_id: &str) -> Result<Jwk, VerificationError> {
        let set = self
            .flights
            .set_with(key_id, false)
            .await
            .map_err(|miss| match miss {
                Miss::Unknown { .. } => VerificationError::UnknownKeyId,
                Miss::Failed {
                    failure: Some(error),
                    ..
                } => repeat(&error),
                Miss::Failed { failure: None, .. } | Miss::Busy { .. } => {
                    VerificationError::Unavailable
                }
            })?;
        set.find(key_id)
            .cloned()
            .ok_or(VerificationError::UnknownKeyId)
    }
}

/// A provider key set. Keys that fail to parse are skipped and logged.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(from = "RawJwkSet")]
pub(crate) struct JwkSet {
    keys: Vec<Jwk>,
}

#[derive(Deserialize)]
struct RawJwkSet {
    keys: Vec<Value>,
}

impl From<RawJwkSet> for JwkSet {
    fn from(raw: RawJwkSet) -> Self {
        let keys = raw
            .keys
            .into_iter()
            .filter_map(|key| {
                serde_json::from_value::<Jwk>(key)
                    .map_err(|error| tracing::warn!(error = %error, "skipping unparseable JWK"))
                    .ok()
            })
            .collect();
        Self { keys }
    }
}

impl JwkSet {
    pub(crate) fn find(&self, key_id: &str) -> Option<&Jwk> {
        self.keys
            .iter()
            .find(|key| key.kid.as_deref() == Some(key_id))
    }
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Jwk {
    kty: String,
    kid: Option<String>,
    #[serde(rename = "use")]
    key_use: Option<String>,
    key_ops: Option<Vec<String>>,
    alg: Option<String>,
    n: Option<String>,
    e: Option<String>,
    crv: Option<String>,
    x: Option<String>,
    y: Option<String>,
}

impl Jwk {
    pub(crate) fn verify(
        &self,
        algorithm: SigningAlgorithm,
        message: &[u8],
        token_signature: &[u8],
    ) -> Result<(), VerificationError> {
        if self.key_use.as_deref().is_some_and(|usage| usage != "sig")
            || self
                .key_ops
                .as_ref()
                .is_some_and(|operations| !operations.iter().any(|operation| operation == "verify"))
            || self
                .alg
                .as_deref()
                .is_some_and(|alg| alg != algorithm.name())
        {
            return Err(VerificationError::KeyNotUsable);
        }
        match algorithm {
            SigningAlgorithm::Rs256 => self.verify_rsa(
                &signature::RSA_PKCS1_2048_8192_SHA256,
                message,
                token_signature,
            ),
            SigningAlgorithm::Rs384 => self.verify_rsa(
                &signature::RSA_PKCS1_2048_8192_SHA384,
                message,
                token_signature,
            ),
            SigningAlgorithm::Rs512 => self.verify_rsa(
                &signature::RSA_PKCS1_2048_8192_SHA512,
                message,
                token_signature,
            ),
            SigningAlgorithm::Ps256 => self.verify_rsa(
                &signature::RSA_PSS_2048_8192_SHA256,
                message,
                token_signature,
            ),
            SigningAlgorithm::Ps384 => self.verify_rsa(
                &signature::RSA_PSS_2048_8192_SHA384,
                message,
                token_signature,
            ),
            SigningAlgorithm::Ps512 => self.verify_rsa(
                &signature::RSA_PSS_2048_8192_SHA512,
                message,
                token_signature,
            ),
            SigningAlgorithm::Es256 => self.verify_ec(
                "P-256",
                &signature::ECDSA_P256_SHA256_FIXED,
                message,
                token_signature,
            ),
            SigningAlgorithm::Es384 => self.verify_ec(
                "P-384",
                &signature::ECDSA_P384_SHA384_FIXED,
                message,
                token_signature,
            ),
            SigningAlgorithm::EdDsa => {
                if self.kty != "OKP" || self.crv.as_deref() != Some("Ed25519") {
                    return Err(VerificationError::KeyAlgorithmMismatch);
                }
                let public_key = decode_component(self.x.as_deref())?;
                signature::UnparsedPublicKey::new(&signature::ED25519, public_key)
                    .verify(message, token_signature)
                    .map_err(|_| VerificationError::InvalidSignature)
            }
        }
    }

    fn verify_rsa(
        &self,
        algorithm: &'static signature::RsaParameters,
        message: &[u8],
        token_signature: &[u8],
    ) -> Result<(), VerificationError> {
        if self.kty != "RSA" {
            return Err(VerificationError::KeyAlgorithmMismatch);
        }
        let modulus = decode_component(self.n.as_deref())?;
        let exponent = decode_component(self.e.as_deref())?;
        signature::RsaPublicKeyComponents {
            n: &modulus,
            e: &exponent,
        }
        .verify(algorithm, message, token_signature)
        .map_err(|_| VerificationError::InvalidSignature)
    }

    fn verify_ec(
        &self,
        curve: &str,
        algorithm: &'static signature::EcdsaVerificationAlgorithm,
        message: &[u8],
        token_signature: &[u8],
    ) -> Result<(), VerificationError> {
        if self.kty != "EC" || self.crv.as_deref() != Some(curve) {
            return Err(VerificationError::KeyAlgorithmMismatch);
        }
        let x = decode_component(self.x.as_deref())?;
        let y = decode_component(self.y.as_deref())?;
        let mut public_key = Vec::with_capacity(1 + x.len() + y.len());
        public_key.push(4);
        public_key.extend_from_slice(&x);
        public_key.extend_from_slice(&y);
        signature::UnparsedPublicKey::new(algorithm, public_key)
            .verify(message, token_signature)
            .map_err(|_| VerificationError::InvalidSignature)
    }
}

fn decode_component(value: Option<&str>) -> Result<Vec<u8>, VerificationError> {
    URL_SAFE_NO_PAD
        .decode(value.ok_or(VerificationError::InvalidJwk)?)
        .map_err(|_| VerificationError::InvalidJwk)
}

#[cfg(test)]
#[path = "jwks_tests.rs"]
mod tests;
