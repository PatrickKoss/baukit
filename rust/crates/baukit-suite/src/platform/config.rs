use super::{
    PlatformEventDecoder, PlatformEventHandler, PlatformInbox, PlatformReceiver,
    StandaloneEntitlements, TicketVerifier,
};
use baukit_config::{LiveSecret, Validate, ValidationError, ValidationErrors};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use url::Url;

const MAX_PRODUCT_ID_BYTES: usize = 64;

/// Embed as `platform` in product settings to load `<PREFIX>__PLATFORM__*`.
/// An absent issuer selects standalone mode. Partial hub settings are invalid.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct PlatformConfig {
    #[serde(deserialize_with = "crate::config::empty_string_as_none")]
    pub hub_issuer: Option<String>,
    #[serde(deserialize_with = "crate::config::empty_string_as_none")]
    pub jwks_url: Option<String>,
    pub product_id: String,
    pub source_app: String,
    pub event_type_prefix: Option<String>,
    /// Secret the hub signs its events with. The receiver reads it on every request, so a reload
    /// replaces it without a restart.
    #[serde(skip_serializing)]
    pub receiver_secret: Option<LiveSecret>,
    /// Secret the receiver also accepts. Outside a rotation it holds the same value as
    /// `receiver_secret`, so its file exists at startup and a later rotation reaches the process.
    #[serde(skip_serializing)]
    pub previous_receiver_secret: Option<LiveSecret>,
    pub standalone_default: StandaloneEntitlements,
}
impl Validate for PlatformConfig {
    fn validate(&self) -> Result<(), ValidationErrors> {
        let mut errors = Vec::new();
        let mut invalid = |field, message| errors.push(ValidationError::new(field, message));
        if self.standalone_default.tier.trim().is_empty() {
            invalid("platform.standalone_default.tier", "must not be empty");
        }
        if let Some(issuer) = &self.hub_issuer {
            if PlatformEventDecoder::new(self.source_app.clone(), self.event_type_prefix.clone())
                .is_err()
            {
                invalid(
                    "platform.source_app",
                    "source_app and event_type_prefix must be valid hub identifiers",
                );
            }
            if !http_url(issuer) {
                invalid(
                    "platform.hub_issuer",
                    "must be an HTTP(S) URL without credentials or fragment",
                );
            }
            if !self.jwks_url.as_deref().is_some_and(http_url) {
                invalid(
                    "platform.jwks_url",
                    "must be an HTTP(S) URL without credentials or fragment",
                );
            }
            if self.product_id.is_empty()
                || self.product_id.len() > MAX_PRODUCT_ID_BYTES
                || !self
                    .product_id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            {
                invalid("platform.product_id", "must be a product identifier");
            }
            if !self
                .receiver_secret
                .as_ref()
                .is_some_and(|s| !s.current().expose().is_empty())
            {
                invalid("platform.receiver_secret", "is required in hub mode");
            }
        } else if !self.source_app.is_empty()
            || self.event_type_prefix.is_some()
            || self.jwks_url.is_some()
            || self.receiver_secret.is_some()
            || self.previous_receiver_secret.is_some()
        {
            invalid(
                "platform.hub_issuer",
                "is required when hub settings are present",
            );
        }
        if self
            .previous_receiver_secret
            .as_ref()
            .is_some_and(|s| s.current().expose().is_empty())
        {
            invalid("platform.previous_receiver_secret", "must not be empty");
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(ValidationErrors::new(errors))
        }
    }
}
impl PlatformConfig {
    pub fn standalone(&self) -> bool {
        self.hub_issuer.is_none()
    }
    /// # Errors
    ///
    /// `ValidationErrors` when the config is invalid, or when hub mode has no `source`.
    pub fn entitlements<C: super::EntitlementCache, S: super::EntitlementSource>(
        &self,
        cache: Arc<C>,
        source: Option<Arc<S>>,
    ) -> Result<super::Entitlements<C, S>, ValidationErrors> {
        self.validate()?;
        Ok(if self.standalone() {
            super::Entitlements::standalone_with(
                self.product_id.clone(),
                self.standalone_default.clone(),
            )
        } else {
            super::Entitlements::hub(
                self.product_id.clone(),
                cache,
                source.ok_or_else(|| {
                    ValidationErrors::new(vec![ValidationError::new(
                        "platform.entitlement_source",
                        "is required in hub mode",
                    )])
                })?,
            )
        })
    }
    /// `ZeroCostCredits` in standalone mode, otherwise `HubCredits` through `hub`.
    ///
    /// # Errors
    ///
    /// `ValidationErrors` when the config is invalid, or in hub mode when `hub` is missing or uses a
    /// product id other than `platform.product_id`.
    pub fn credits(
        &self,
        hub: Option<Arc<super::HubClient>>,
    ) -> Result<super::PlatformCredits, ValidationErrors> {
        self.validate()?;
        if self.standalone() {
            return Ok(super::PlatformCredits::Zero(super::ZeroCostCredits::new(
                self.product_id.clone(),
            )));
        }
        let hub = hub.ok_or_else(|| {
            ValidationErrors::new(vec![ValidationError::new(
                "platform_client",
                "is required for credits in hub mode",
            )])
        })?;
        if hub.product_id() != self.product_id {
            return Err(ValidationErrors::new(vec![ValidationError::new(
                "platform_client",
                "must use platform.product_id",
            )]));
        }
        Ok(super::PlatformCredits::Hub(super::HubCredits::new(hub)))
    }
    /// # Errors
    ///
    /// `ValidationErrors` when the config is invalid or a receiver secret is set but the source app,
    /// event type prefix or a secret is empty or malformed.
    pub fn receiver<I: PlatformInbox, H: PlatformEventHandler>(
        &self,
        inbox: Arc<I>,
        handler: Arc<H>,
    ) -> Result<Option<PlatformReceiver<I, H>>, ValidationErrors> {
        self.validate()?;
        self.receiver_secret
            .clone()
            .map(|secret| {
                let decoder = PlatformEventDecoder::new(
                    self.source_app.clone(),
                    self.event_type_prefix.clone(),
                )
                .map_err(|_| {
                    ValidationErrors::new(vec![ValidationError::new(
                        "platform.source_app",
                        "invalid hub identifiers",
                    )])
                })?;
                PlatformReceiver::new(
                    decoder,
                    secret,
                    self.previous_receiver_secret.clone(),
                    inbox,
                    handler,
                )
                .map_err(|_| {
                    ValidationErrors::new(vec![ValidationError::new(
                        "platform.receiver_secret",
                        "invalid secret",
                    )])
                })
            })
            .transpose()
    }
    /// The caller supplies the guarded client's public, local or private-network policy.
    ///
    /// # Errors
    ///
    /// `ValidationErrors` when the config is invalid or the issuer, product id or JWKS URL is
    /// rejected by [`TicketVerifier::new`].
    pub fn ticket_verifier(
        &self,
        client: baukit_egress::GuardedClient,
    ) -> Result<Option<TicketVerifier>, ValidationErrors> {
        self.validate()?;
        match (&self.hub_issuer, &self.jwks_url) {
            (Some(issuer), Some(jwks)) => {
                TicketVerifier::new(issuer.clone(), self.product_id.clone(), jwks, client)
                    .map(Some)
                    .map_err(|_| {
                        ValidationErrors::new(vec![ValidationError::new(
                            "platform.jwks_url",
                            "invalid ticket verifier settings",
                        )])
                    })
            }
            _ => Ok(None),
        }
    }
}
fn http_url(value: &str) -> bool {
    Url::parse(value).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::HubClientConfig;
    use baukit_auth::client_auth::ClientAuth;
    use baukit_config::Secret;

    #[test]
    fn serialized_sections_round_trip_without_secrets() {
        let platform = PlatformConfig {
            hub_issuer: Some("https://hub.example".into()),
            product_id: "alpha".into(),
            receiver_secret: Some(LiveSecret::fixed(Secret::new("hidden".into()))),
            ..PlatformConfig::default()
        };
        let value = serde_json::to_value(&platform).expect("serialize platform");
        assert!(value.get("receiver_secret").is_none());
        let restored: PlatformConfig = serde_json::from_value(value).expect("deserialize platform");
        assert_eq!(restored.hub_issuer.as_deref(), Some("https://hub.example"));
        assert_eq!(restored.standalone_default.tier, "free");

        let hub = HubClientConfig {
            api_url: "https://hub.example/api".into(),
            client_auth: Some(ClientAuth::ClientSecretBasic {
                client_secret: LiveSecret::fixed(Secret::new("hidden".into())),
            }),
            ..HubClientConfig::default()
        };
        let value = serde_json::to_value(&hub).expect("serialize hub client");
        assert!(value.get("client_auth").is_none());
        let restored: HubClientConfig =
            serde_json::from_value(value).expect("deserialize hub client");
        assert_eq!(restored.api_url, "https://hub.example/api");
    }
}
