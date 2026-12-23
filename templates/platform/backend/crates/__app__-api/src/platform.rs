use axum::http::{
    HeaderMap,
    header::{self, HeaderValue, InvalidHeaderValue},
};
use baukit_config::{LiveSecret, ValidationError, ValidationErrors};
use baukit_egress::{AddressPolicy, EgressError, EgressOptions, EgressRequest, GuardedClient};
{% if context.auth_enabled %}use baukit_suite::platform::{
    EntitlementSnapshot, EntitlementSource, EntitlementSourceError, PlatformConfig, TicketVerifier,
};
{% else %}use baukit_suite::platform::{
    EntitlementSnapshot, EntitlementSource, EntitlementSourceError, HubClient, HubClientConfig,
    PlatformConfig, TicketVerifier,
};
{% endif %}use serde::{Deserialize, Serialize};
use url::Url;

const RESPONSE_LIMIT: usize = 64 * 1024;
/// Retry hint when the hub client sheds load without naming a delay.
const SATURATED_RETRY_AFTER: std::time::Duration = std::time::Duration::from_secs(1);

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct PlatformHubConfig {
    pub ticket_url: Option<String>,
    #[serde(skip_serializing)]
    pub service_token: Option<LiveSecret>,
    pub allow_local_http: bool,
{% if context.auth_enabled %}    /// Hub API base URL. When set in hub mode, organization membership reads go to
    /// `<api_url>/platform/v1/accounts/{suiteSubject}/organizations`.
{% else %}    /// Hub API base URL. Erasure completion reports go to `<api_url>/platform/v1/...`.
{% endif %}    pub api_url: Option<String>,
{% if context.auth_enabled %}    /// The hub's identity domain. The caller's suite subject is `<identity_domain>|<sub>`.
    /// Required with `api_url`.
    pub identity_domain: Option<String>,
{% endif %}}

impl PlatformHubConfig {
    pub fn validate_for(&self, platform: &PlatformConfig) -> Result<(), ValidationErrors> {
        let valid = if platform.standalone() {
            self.ticket_url.is_none()
                && self.api_url.is_none()
{% if context.auth_enabled %}                && self.identity_domain.is_none()
{% endif %}                && self.service_token.is_none()
                && !self.allow_local_http
        } else {
            self.ticket_url
                .as_deref()
                .is_some_and(|value| self.valid_hub_url(value))
{% if context.auth_enabled %}                && self
                    .api_url
                    .as_deref()
                    .is_none_or(|value| self.valid_hub_url(value))
                && self.api_url.is_some() == self.identity_domain.is_some()
                && self
                    .identity_domain
                    .as_deref()
                    .is_none_or(valid_identity_domain)
{% else %}                && self
                    .api_url
                    .as_deref()
                    .is_some_and(|value| self.valid_hub_url(value))
{% endif %}                && self.service_token.as_ref().is_some_and(|token| {
                    !token.current().expose().is_empty() && json_headers(token).is_ok()
                })
        };
        if valid {
            Ok(())
        } else {
            Err(ValidationErrors::new(vec![ValidationError::new(
                "platform_hub",
                "hub mode requires a ticket URL{% if not context.auth_enabled %}, an API URL{% endif %} and service token{% if context.auth_enabled %}, and either both or neither of a valid API URL and identity domain{% endif %}; standalone mode requires none of them",
            )]))
        }
    }

    fn valid_hub_url(&self, value: &str) -> bool {
        Url::parse(value).is_ok_and(|url| {
            (url.scheme() == "https" || self.allow_local_http && url.scheme() == "http")
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none()
        })
    }

    pub(crate) fn hub_client(
        &self,
        platform: &PlatformConfig,
    ) -> Result<GuardedClient, Box<dyn std::error::Error>> {
        let policy = if self.allow_local_http {
            AddressPolicy::AllowLoopback
        } else {
            AddressPolicy::PublicOnly
        };
        let options = EgressOptions::default()
            .with_policy(policy)
            .with_max_response_bytes(RESPONSE_LIMIT)?
            .with_error_body_limit(RESPONSE_LIMIT)?;
        let options = [&self.ticket_url, &self.api_url, &platform.jwks_url]
            .into_iter()
            .flatten()
            .filter_map(|value| Url::parse(value).ok())
            .fold(options, |options, url| options.with_named_host(&url));
        Ok(GuardedClient::new("hub", options)?)
    }
}

fn json_headers(token: &LiveSecret) -> Result<HeaderMap, InvalidHeaderValue> {
    let mut authorization = HeaderValue::from_str(&format!("Bearer {}", token.current().expose()))?;
    authorization.set_sensitive(true);
    let mut headers = HeaderMap::new();
    headers.insert(header::AUTHORIZATION, authorization);
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    Ok(headers)
}

{% if context.auth_enabled %}fn valid_identity_domain(domain: &str) -> bool {
    !domain.is_empty()
        && domain.trim() == domain
        && !domain.contains('|')
        && !domain.chars().any(char::is_control)
}

{% endif %}/// POSTs {suiteSubject, productId} and verifies the returned {ticket} with hub JWKS.
pub struct HubTicketSource {
    client: GuardedClient,
    url: Url,
    service_token: LiveSecret,
    verifier: TicketVerifier,
{% if context.auth_enabled %}    pub(crate) product_id: String,
{% endif %}}

impl HubTicketSource {
    pub fn new(
        platform: &PlatformConfig,
        hub: &PlatformHubConfig,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        hub.validate_for(platform)?;
        let url = Url::parse(
            hub.ticket_url
                .as_deref()
                .ok_or("hub ticket URL is required")?,
        )?;
        let client = hub.hub_client(platform)?;
        let verifier = platform
            .ticket_verifier(client.clone())?
            .ok_or("hub mode is required")?;
        let service_token = hub
            .service_token
            .clone()
            .ok_or("hub service token is required")?;
        Ok(Self {
            client,
            url,
            service_token,
            verifier,
{% if context.auth_enabled %}            product_id: platform.product_id.clone(),
{% endif %}        })
    }

    /// POSTs {suiteSubject, productId} and returns the unverified ticket.
    pub(crate) async fn fetch_ticket(
        &self,
        subject: &str,
        product_id: &str,
    ) -> Result<String, EntitlementSourceError> {
        let body = serde_json::to_vec(&serde_json::json!({
            "suiteSubject": subject,
            "productId": product_id,
        }))
        .map_err(|_| EntitlementSourceError::Invalid)?;
        let headers =
            json_headers(&self.service_token).map_err(|_| EntitlementSourceError::Unavailable)?;
        let response = self
            .client
            .execute(
                EgressRequest::post(self.url.clone())
                    .with_headers(headers)
                    .with_body(body),
            )
            .await
            .map_err(|error| source_error(&error))?;
        let response: TicketResponse =
            serde_json::from_slice(response.body()).map_err(|_| EntitlementSourceError::Invalid)?;
        Ok(response.ticket)
    }
}

#[derive(Deserialize)]
struct TicketResponse {
    ticket: String,
}

impl EntitlementSource for HubTicketSource {
    async fn pull(
        &self,
        subject: &str,
        product_id: &str,
    ) -> Result<EntitlementSnapshot, EntitlementSourceError> {
        let ticket = self.fetch_ticket(subject, product_id).await?;
        let claims = self
            .verifier
            .verify(&ticket)
            .await
            .map_err(|_| EntitlementSourceError::Unavailable)?;
        if claims.sub != subject || claims.aud != product_id {
            return Err(EntitlementSourceError::Invalid);
        }
        Ok(claims.into())
    }
}

{% if not context.auth_enabled %}/// Reports finished erasures through `HubClient::report_erasure`, with the
/// hub service token as the bearer.
pub struct HubErasureCompletions {
    client: HubClient,
}

impl HubErasureCompletions {
    pub fn new(
        platform: &PlatformConfig,
        hub: &PlatformHubConfig,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        hub.validate_for(platform)?;
        let config = HubClientConfig {
            api_url: hub.api_url.clone().ok_or("hub API URL is required")?,
            token: hub.service_token.clone(),
            ..HubClientConfig::default()
        };
        Ok(Self {
            client: HubClient::new(&config, &platform.product_id, hub.hub_client(platform)?)?,
        })
    }
}

impl {{ context.app_crate }}_ports::ErasureCompletions for HubErasureCompletions {
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn report(
        &self,
        erasure_id: uuid::Uuid,
    ) -> Result<(), baukit_suite::platform::PlatformError> {
        self.client
            .report_erasure(erasure_id, baukit_suite::platform::ErasureReport::Completed)
            .await
            .map(|_| ())
            .map_err(|error| {
                tracing::warn!(error = %error, message = "hub erasure completion report failed");
                baukit_suite::platform::PlatformError::Unavailable
            })
    }
}

{% endif %}/// Maps a failed hub call. An open breaker or a full bulkhead cools the
/// entitlement path down instead of reporting the hub as broken.
fn source_error(error: &EgressError) -> EntitlementSourceError {
    match error {
        EgressError::CircuitOpen { retry_after } => EntitlementSourceError::CoolingDown {
            retry_after: *retry_after,
        },
        EgressError::Saturated => EntitlementSourceError::CoolingDown {
            retry_after: error
                .retry_class()
                .retry_after()
                .unwrap_or(SATURATED_RETRY_AFTER),
        },
        EgressError::Status {
            status,
            body: Some(body),
            ..
        } => EntitlementSourceError::from_hub_response(
            status.as_u16(),
            body.problem_code().unwrap_or(""),
        ),
        _ => EntitlementSourceError::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use baukit_egress::EgressError;
    use baukit_suite::platform::EntitlementSourceError;

    use super::{PlatformConfig, PlatformHubConfig, source_error};

    #[test]
    fn the_hub_client_names_the_configured_hosts() -> Result<(), Box<dyn std::error::Error>> {
        let hub = PlatformHubConfig {
            ticket_url: Some("https://tickets.example/internal".to_owned()),
            api_url: Some("https://api.example".to_owned()),
            ..PlatformHubConfig::default()
        };
        let platform = PlatformConfig {
            jwks_url: Some("https://keys.example/jwks".to_owned()),
            ..PlatformConfig::default()
        };

        let client = hub.hub_client(&platform)?;

        assert_eq!(
            client.options().named_hosts(),
            ["tickets.example", "api.example", "keys.example"]
        );
        Ok(())
    }

    #[test]
    fn an_open_circuit_cools_the_source_down() {
        let retry_after = Duration::from_secs(9);
        assert!(matches!(
            source_error(&EgressError::CircuitOpen { retry_after }),
            EntitlementSourceError::CoolingDown { retry_after: delay } if delay == retry_after
        ));
    }

    #[test]
    fn a_saturated_client_cools_the_source_down() {
        assert!(matches!(
            source_error(&EgressError::Saturated),
            EntitlementSourceError::CoolingDown { retry_after } if !retry_after.is_zero()
        ));
    }
}
