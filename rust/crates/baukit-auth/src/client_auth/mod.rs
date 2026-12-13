//! OAuth client authentication for requests to an authorization server.
//!
//! [`ClientAuth`] is the configured method. [`OAuthClient`] adds it to form requests for the
//! token, revocation and introspection endpoints and sends them through a [`GuardedClient`].

mod assertion;
mod error;
mod reread;

use std::{error::Error as _, fmt, path::PathBuf, sync::Arc, time::Duration};

use axum::http::{
    HeaderMap, HeaderValue,
    header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use baukit_config::{LiveSecret, PollOutcome, SecretVersion};
use baukit_core::clock::{Clock, SystemClock};
use baukit_egress::{EgressError, EgressRequest, EgressResponse, GuardedClient};
use serde::Deserialize;
use tokio::time::Instant;
use url::{Url, form_urlencoded};
use zeroize::Zeroizing;

use assertion::Assertion;
pub use error::{ClientAuthError, OAuthClientError, OAuthErrorCode};
use reread::SharedReread;

const CLIENT_SECRET_BASIC: &str = "client_secret_basic";
const JWT_BEARER_ASSERTION: &str = "urn:ietf:params:oauth:client-assertion-type:jwt-bearer";

/// How an OAuth client proves its identity to the authorization server.
///
/// In configuration, `method` selects the variant, for example
/// `{ method = "client_secret_basic", client_secret = "..." }`. A setting that the method
/// does not use is an error.
#[derive(Clone, Debug, Deserialize)]
#[serde(from = "ClientAuthSettings")]
pub enum ClientAuth {
    /// `none`: a public client, which sends only its `client_id`.
    None,
    /// `client_secret_basic`: the secret in the `Authorization` header.
    ClientSecretBasic {
        /// The client secret.
        client_secret: LiveSecret,
    },
    /// `client_secret_post`: the secret in the form body.
    ClientSecretPost {
        /// The client secret.
        client_secret: LiveSecret,
    },
    /// `client_assertion_file`: a signed JWT that something else issues and renews, such as a
    /// projected Kubernetes `ServiceAccount` token (RFC 7523).
    ClientAssertionFile {
        /// The file that holds the JWT.
        path: PathBuf,
    },
}

/// Serde ignores `deny_unknown_fields` on a unit variant of a tagged enum, so `None` has braces.
#[derive(Deserialize)]
#[serde(tag = "method", rename_all = "snake_case", deny_unknown_fields)]
enum ClientAuthSettings {
    None {},
    ClientSecretBasic { client_secret: LiveSecret },
    ClientSecretPost { client_secret: LiveSecret },
    ClientAssertionFile { path: PathBuf },
}

impl From<ClientAuthSettings> for ClientAuth {
    fn from(settings: ClientAuthSettings) -> Self {
        match settings {
            ClientAuthSettings::None {} => Self::None,
            ClientAuthSettings::ClientSecretBasic { client_secret } => {
                Self::ClientSecretBasic { client_secret }
            }
            ClientAuthSettings::ClientSecretPost { client_secret } => {
                Self::ClientSecretPost { client_secret }
            }
            ClientAuthSettings::ClientAssertionFile { path } => Self::ClientAssertionFile { path },
        }
    }
}

impl ClientAuth {
    /// The method's name in configuration.
    #[must_use]
    pub const fn method(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::ClientSecretBasic { .. } => CLIENT_SECRET_BASIC,
            Self::ClientSecretPost { .. } => "client_secret_post",
            Self::ClientAssertionFile { .. } => "client_assertion_file",
        }
    }

    /// The method's name in `token_endpoint_auth_methods_supported`.
    const fn registered_method(&self) -> &'static str {
        match self {
            Self::ClientAssertionFile { .. } => "private_key_jwt",
            _ => self.method(),
        }
    }

    /// Checks the method against `token_endpoint_auth_methods_supported` of a discovery document.
    ///
    /// Pass `None` when the document has no such list. The server then supports only
    /// `client_secret_basic` (RFC 8414, section 2). `client_assertion_file` needs
    /// `private_key_jwt` in the list.
    ///
    /// `none` always passes. Servers accept public clients without naming `none`, so a missing
    /// entry says nothing about them.
    ///
    /// # Errors
    ///
    /// [`ClientAuthError::UnsupportedMethod`] when the server does not list the method.
    pub fn check_supported(&self, supported: Option<&[String]>) -> Result<(), ClientAuthError> {
        if matches!(self, Self::None) {
            return Ok(());
        }
        let required = self.registered_method();
        let listed = match supported {
            Some(methods) => methods.iter().any(|method| method == required),
            None => required == CLIENT_SECRET_BASIC,
        };
        if listed {
            return Ok(());
        }
        Err(ClientAuthError::UnsupportedMethod {
            method: self.method(),
            required,
        })
    }

    /// Checks that the method proves the client's identity, which the `client_credentials` grant
    /// and token introspection need.
    ///
    /// # Errors
    ///
    /// [`ClientAuthError::PublicClient`] for `none` and [`ClientAuthError::EmptySecret`] when the
    /// secret is empty.
    pub fn check_confidential(&self) -> Result<(), ClientAuthError> {
        if matches!(self, Self::None) {
            return Err(ClientAuthError::PublicClient);
        }
        if self
            .secret()
            .is_some_and(|secret| secret.current().expose().is_empty())
        {
            return Err(ClientAuthError::EmptySecret);
        }
        Ok(())
    }

    const fn secret(&self) -> Option<&LiveSecret> {
        match self {
            Self::ClientSecretBasic { client_secret }
            | Self::ClientSecretPost { client_secret } => Some(client_secret),
            Self::None | Self::ClientAssertionFile { .. } => None,
        }
    }
}

/// The credential of one request.
enum Credential {
    Public,
    Basic(SecretVersion),
    Post(SecretVersion),
    Assertion(Assertion),
}

impl Credential {
    const fn secret(&self) -> Option<&SecretVersion> {
        match self {
            Self::Basic(secret) | Self::Post(secret) => Some(secret),
            Self::Public | Self::Assertion(_) => None,
        }
    }
}

/// Sends authenticated form requests to an authorization server.
///
/// Every request uses the current secret or reads the assertion file again. Clones share their
/// state.
#[derive(Clone)]
pub struct OAuthClient<K = SystemClock> {
    client: GuardedClient,
    client_id: String,
    auth: ClientAuth,
    rereads: Arc<SharedReread>,
    clock: K,
}

impl OAuthClient {
    /// Creates a client that sends through `client`.
    ///
    /// # Errors
    ///
    /// [`ClientAuthError::EmptyClientId`], or [`ClientAuthError::ErrorBodiesDisabled`] when
    /// `client` was built without
    /// [`EgressOptions::with_error_body_limit`](baukit_egress::EgressOptions::with_error_body_limit).
    /// The OAuth error code is in the body.
    pub fn new(
        client: GuardedClient,
        client_id: impl Into<String>,
        auth: ClientAuth,
    ) -> Result<Self, ClientAuthError> {
        Self::with_clock(client, client_id, auth, SystemClock)
    }
}

impl<K: Clock> OAuthClient<K> {
    /// [`OAuthClient::new`] with the clock that decides whether an assertion has expired.
    ///
    /// # Errors
    ///
    /// Fails like [`OAuthClient::new`].
    pub fn with_clock(
        client: GuardedClient,
        client_id: impl Into<String>,
        auth: ClientAuth,
        clock: K,
    ) -> Result<Self, ClientAuthError> {
        let client_id = client_id.into();
        if client_id.is_empty() {
            return Err(ClientAuthError::EmptyClientId);
        }
        if client.options().error_body_limit().is_none() {
            return Err(ClientAuthError::ErrorBodiesDisabled);
        }
        Ok(Self {
            client,
            client_id,
            auth,
            rereads: Arc::default(),
            clock,
        })
    }

    /// The OAuth client identifier.
    #[must_use]
    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    /// Posts `fields` as a form with the client authentication added.
    ///
    /// `fields` must not contain `client_id`, `client_secret` or a `client_assertion` parameter.
    ///
    /// When the server refuses a client secret, the call rereads the secret files and sends the
    /// request once more, but only if the secret changed. The server refuses a secret with
    /// `invalid_client`, or with 401 and `unauthorized_client` as Keycloak does. The reread
    /// and the second request get what the first one left of the request timeout of the
    /// [`GuardedClient`], so the whole call stays within one timeout.
    ///
    /// A credential fault and a refused client are logged as warnings, without the credential.
    ///
    /// # Errors
    ///
    /// [`OAuthClientError::Credential`] when nothing was sent because the credential cannot be
    /// used, [`OAuthClientError::ClientRefused`] when the server refused the client,
    /// [`OAuthClientError::Rejected`] for another OAuth error, and
    /// [`OAuthClientError::Request`] for everything else.
    pub async fn post_form(
        &self,
        endpoint: &Url,
        fields: &[(&str, &str)],
    ) -> Result<EgressResponse, OAuthClientError> {
        let outcome = self.post_authenticated(endpoint, fields).await;
        if let Err(
            error @ (OAuthClientError::Credential(_) | OAuthClientError::ClientRefused { .. }),
        ) = &outcome
        {
            tracing::warn!(
                client_id = %self.client_id,
                method = self.auth.method(),
                %error,
                cause = error.source().map(tracing::field::display),
                "OAuth client authentication failed"
            );
        }
        outcome
    }

    async fn post_authenticated(
        &self,
        endpoint: &Url,
        fields: &[(&str, &str)],
    ) -> Result<EgressResponse, OAuthClientError> {
        let started = Instant::now();
        let credential = self.credential().await?;
        let outcome = self.send(endpoint, fields, &credential).await;
        let (Err(OAuthClientError::ClientRefused { .. }), Some(refused)) =
            (&outcome, credential.secret())
        else {
            return outcome;
        };
        let remaining = self.request_timeout().saturating_sub(started.elapsed());
        let retry = async {
            if !self.secret_changed_since(refused).await {
                return None;
            }
            Some(match self.credential().await {
                Ok(credential) => self.send(endpoint, fields, &credential).await,
                Err(fault) => Err(fault.into()),
            })
        };
        match tokio::time::timeout(remaining, retry).await {
            Ok(None) => outcome,
            Ok(Some(second)) => second,
            Err(_) => Err(OAuthClientError::Request(EgressError::Timeout)),
        }
    }

    const fn request_timeout(&self) -> Duration {
        self.client.options().request_timeout()
    }

    async fn credential(&self) -> Result<Credential, ClientAuthError> {
        Ok(match &self.auth {
            ClientAuth::None => Credential::Public,
            ClientAuth::ClientSecretBasic { client_secret } => {
                Credential::Basic(client_secret.current())
            }
            ClientAuth::ClientSecretPost { client_secret } => {
                Credential::Post(client_secret.current())
            }
            ClientAuth::ClientAssertionFile { path } => {
                let assertion = Assertion::read(path).await?;
                let expired_at = assertion.unverified_expiry();
                if expired_at <= self.clock.now() {
                    return Err(ClientAuthError::AssertionExpired {
                        path: path.clone(),
                        expired_at,
                    });
                }
                Credential::Assertion(assertion)
            }
        })
    }

    async fn secret_changed_since(&self, refused: &SecretVersion) -> bool {
        let Some(secret) = self.auth.secret() else {
            return false;
        };
        let changed = || secret.current().generation() != refused.generation();
        let seen = self.rereads.started();
        if changed() {
            return true;
        }
        let files = secret.clone();
        self.rereads
            .run_unless_started_since(seen, move || {
                if let PollOutcome::Rejected(reason) = files.reread() {
                    tracing::warn!(%reason, "could not reread a refused client secret");
                }
            })
            .await;
        changed()
    }

    async fn send(
        &self,
        endpoint: &Url,
        fields: &[(&str, &str)],
        credential: &Credential,
    ) -> Result<EgressResponse, OAuthClientError> {
        let request = self.request(endpoint, fields, credential)?;
        Ok(self.client.execute(request).await?)
    }

    fn request(
        &self,
        endpoint: &Url,
        fields: &[(&str, &str)],
        credential: &Credential,
    ) -> Result<EgressRequest, ClientAuthError> {
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        let mut form = form_urlencoded::Serializer::new(String::new());
        form.extend_pairs(fields);
        match credential {
            Credential::Public => {
                form.append_pair("client_id", &self.client_id);
            }
            Credential::Basic(secret) => {
                headers.insert(
                    AUTHORIZATION,
                    basic_authorization(&self.client_id, secret.expose())?,
                );
            }
            Credential::Post(secret) => {
                form.append_pair("client_id", &self.client_id)
                    .append_pair("client_secret", secret.expose());
            }
            Credential::Assertion(assertion) => {
                form.append_pair("client_id", &self.client_id)
                    .append_pair("client_assertion_type", JWT_BEARER_ASSERTION)
                    .append_pair("client_assertion", assertion.expose());
            }
        }
        Ok(EgressRequest::post(endpoint.clone())
            .with_headers(headers)
            .with_body(form.finish()))
    }
}

impl<K> fmt::Debug for OAuthClient<K> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OAuthClient")
            .field("client_id", &self.client_id)
            .field("method", &self.auth.method())
            .finish_non_exhaustive()
    }
}

/// Form-encodes both parts before joining them, as RFC 6749 section 2.3.1 requires.
fn basic_authorization(client_id: &str, secret: &str) -> Result<HeaderValue, ClientAuthError> {
    let encode = |value: &str| {
        Zeroizing::new(form_urlencoded::byte_serialize(value.as_bytes()).collect::<String>())
    };
    let pair = Zeroizing::new(format!(
        "{}:{}",
        encode(client_id).as_str(),
        encode(secret).as_str()
    ));
    let header = Zeroizing::new(format!("Basic {}", STANDARD.encode(pair.as_bytes())));
    let mut value = HeaderValue::from_str(&header).map_err(ClientAuthError::Header)?;
    value.set_sensitive(true);
    Ok(value)
}
