use baukit_core::clock::{Clock, SystemClock};
use baukit_resilience::startup::ErrorChain;
use std::{
    future::Future,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use aws_lc_rs::signature;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use baukit_egress::GuardedClient;
use reqwest::Url;
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::watch;
use tracing::Instrument as _;

use super::VerificationError;
use crate::kernels::jwks_refresh_allowed;
use crate::oidc_http::{self, Document};
use crate::{OidcConfig, SigningAlgorithm};

const AUTH_KEY_CACHE_REQUESTS_TOTAL: &str = "auth_key_cache_requests_total";
const OIDC_SOURCE: &str = "oidc";
const LOOKUP_FRESH: &str = "fresh";
const LOOKUP_STALE: &str = "stale";
const LOOKUP_FETCHED: &str = "fetched";
const LOOKUP_FAILED: &str = "failed";

fn record(result: &'static str) {
    metrics::counter!(
        AUTH_KEY_CACHE_REQUESTS_TOTAL,
        "source" => OIDC_SOURCE,
        "result" => baukit_telemetry::MetricLabel::fixed(result).as_label()
    )
    .increment(1);
}

/// Fetches the provider's current key set. A fetch must end on its own, because
/// callers wait for it: the egress client bounds the HTTP source.
pub(crate) trait FetchKeys: Clone + Send + Sync + 'static {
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
}

impl JwksPolicy {
    pub(crate) fn from_config(config: &OidcConfig) -> Self {
        Self {
            ttl: config.cache_ttl,
            cooldown: config.jwks_refresh_cooldown.min(config.cache_ttl),
            stale_grace: config.jwks_stale_grace,
        }
    }

    fn usable_until(&self, fetched_at: Duration) -> Duration {
        fetched_at
            .saturating_add(self.ttl)
            .saturating_add(self.stale_grace)
    }
}

struct Snapshot {
    set: JwkSet,
    fetched_at: Duration,
}

type Arrival = watch::Receiver<Option<Arc<Snapshot>>>;

/// The last fetched key set with single-flight refreshes.
///
/// A key within the TTL never waits on a fetch. An unknown `kid` joins the
/// running fetch, or starts one at most once per cooldown across all kids. After
/// the TTL a failed refresh keeps serving the stale set until the grace runs out.
///
/// A fetch runs in its own task, so a caller that goes away does not stop it. The
/// cooldown counts from the end of a fetch, also of one that panicked.
pub(crate) struct JwksCache<C = SystemClock> {
    shared: Arc<Shared<C>>,
}

struct Shared<C> {
    clock: C,
    origin: Instant,
    policy: JwksPolicy,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    snapshot: Option<Arc<Snapshot>>,
    last_attempt: Option<Duration>,
    running: Option<Arrival>,
}

enum Lookup<C: Clock> {
    Fresh(Jwk),
    Stale(Jwk),
    Refused(VerificationError),
    Join(Arrival),
    Lead {
        flight: Flight<C>,
        arrival: Arrival,
        stale: Option<Jwk>,
    },
}

impl JwksCache {
    pub(crate) fn new(policy: JwksPolicy) -> Self {
        Self::with_clock(policy, SystemClock)
    }
}

impl<C: Clock> JwksCache<C> {
    pub(crate) fn with_clock(policy: JwksPolicy, clock: C) -> Self {
        Self {
            shared: Arc::new(Shared {
                origin: clock.instant(),
                clock,
                policy,
                state: Mutex::default(),
            }),
        }
    }

    pub(crate) async fn key_for<S: FetchKeys>(
        &self,
        source: &S,
        key_id: &str,
    ) -> Result<Jwk, VerificationError> {
        match self.shared.look_up(key_id) {
            Lookup::Fresh(key) => {
                record(LOOKUP_FRESH);
                Ok(key)
            }
            Lookup::Stale(key) => {
                record(LOOKUP_STALE);
                Ok(key)
            }
            Lookup::Refused(error) => Err(error),
            Lookup::Join(arrival) => arrived_key(arrival, key_id).await,
            Lookup::Lead {
                flight,
                arrival,
                stale,
            } => match (flight.launch(source.clone()).await, stale) {
                (Ok(()), _) => arrived_key(arrival, key_id).await,
                (Err(_), Some(stale)) => {
                    record(LOOKUP_STALE);
                    Ok(stale)
                }
                (Err(error), None) => Err(error),
            },
        }
    }
}

async fn arrived_key(mut arrival: Arrival, key_id: &str) -> Result<Jwk, VerificationError> {
    let snapshot = arrival
        .wait_for(Option::is_some)
        .await
        .map_err(|_| VerificationError::Unavailable)?
        .clone()
        .ok_or(VerificationError::Unavailable)?;
    snapshot
        .set
        .find(key_id)
        .cloned()
        .ok_or(VerificationError::UnknownKeyId)
}

impl<C: Clock> Shared<C> {
    fn now(&self) -> Duration {
        self.clock.instant().saturating_duration_since(self.origin)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn look_up(self: &Arc<Self>, key_id: &str) -> Lookup<C> {
        let mut state = self.state();
        let now = self.now();
        let usable = state
            .snapshot
            .as_ref()
            .filter(|snapshot| now < self.policy.usable_until(snapshot.fetched_at));
        let has_usable_set = usable.is_some();
        let known = usable.and_then(|snapshot| {
            let key = snapshot.set.find(key_id)?.clone();
            Some((
                key,
                now.saturating_sub(snapshot.fetched_at) < self.policy.ttl,
            ))
        });
        let stale = match known {
            Some((key, true)) => return Lookup::Fresh(key),
            Some((key, false)) => Some(key),
            None => None,
        };
        if let Some(arrival) = &state.running {
            return stale.map_or_else(|| Lookup::Join(arrival.clone()), Lookup::Stale);
        }
        if !jwks_refresh_allowed(state.last_attempt, now, self.policy.cooldown) {
            return match stale {
                Some(key) => Lookup::Stale(key),
                None if has_usable_set => Lookup::Refused(VerificationError::UnknownKeyId),
                None => Lookup::Refused(VerificationError::Unavailable),
            };
        }
        let (landing, arrival) = watch::channel(None);
        state.running = Some(arrival.clone());
        Lookup::Lead {
            flight: Flight {
                shared: Arc::clone(self),
                landing,
                fetched: None,
            },
            arrival,
            stale,
        }
    }
}

/// The one running fetch. Dropping it ends the flight on every path: a stored
/// set, a failure, a panic, or a runtime that shuts down.
struct Flight<C: Clock> {
    shared: Arc<Shared<C>>,
    landing: watch::Sender<Option<Arc<Snapshot>>>,
    fetched: Option<JwkSet>,
}

impl<C: Clock> Flight<C> {
    /// Runs the fetch in its own task and waits for it. Without a tokio runtime
    /// the caller runs it.
    async fn launch<S: FetchKeys>(self, source: S) -> Result<(), VerificationError> {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return self.fly(source).await;
        };
        runtime
            .spawn(self.fly(source).in_current_span())
            .await
            .unwrap_or_else(|error| {
                tracing::error!(error = %error, "JWKS fetch task did not finish");
                Err(VerificationError::Unavailable)
            })
    }

    async fn fly<S: FetchKeys>(mut self, source: S) -> Result<(), VerificationError> {
        let set = source
            .fetch()
            .await
            .inspect_err(|error| tracing::warn!(error = %ErrorChain(error), "JWKS fetch failed"))?;
        self.fetched = Some(set);
        Ok(())
    }
}

impl<C: Clock> Drop for Flight<C> {
    fn drop(&mut self) {
        let fetched = self.fetched.take();
        record(if fetched.is_some() {
            LOOKUP_FETCHED
        } else {
            LOOKUP_FAILED
        });
        let mut state = self.shared.state();
        let ended = self.shared.now();
        state.last_attempt = Some(ended);
        state.running = None;
        if let Some(set) = fetched {
            let snapshot = Arc::new(Snapshot {
                set,
                fetched_at: ended,
            });
            state.snapshot = Some(Arc::clone(&snapshot));
            self.landing.send_replace(Some(snapshot));
        }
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
