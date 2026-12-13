use std::{collections::BTreeMap, sync::RwLock, time::Duration};

use aws_lc_rs::digest;
use axum::http::{HeaderMap, header::AUTHORIZATION};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use baukit_auth::{OidcConfig, OidcVerifier, constant_time_eq};

use super::{JwtFixtureError, MockOidcServer, MockState};

const JWT_BEARER: &str = "urn:ietf:params:oauth:client-assertion-type:jwt-bearer";

/// How a client registered with [`MockOidcServer::register_client`] authenticates.
///
/// This type has no `Debug`, because it holds a client secret.
#[derive(Clone)]
#[non_exhaustive]
pub enum MockClientAuth {
    /// A public client. It sends only its `client_id`.
    None,
    /// The secret in an HTTP `Authorization: Basic` header.
    ClientSecretBasic {
        /// The client secret.
        client_secret: String,
    },
    /// The secret as the form field `client_secret`.
    ClientSecretPost {
        /// The client secret.
        client_secret: String,
    },
    /// A JWT from an issuer added with [`MockOidcServer::trust_assertion_issuer`].
    ClientAssertion {
        /// The `iss` claim of the JWT.
        issuer: String,
        /// The `sub` claim of the JWT, such as `system:serviceaccount:shop:api`.
        subject: String,
    },
}

/// What the token endpoint of [`MockOidcServer`] answers to a wrong client secret.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub enum MockWrongSecretAnswer {
    /// 401 with `invalid_client`, as RFC 6749 (section 5.2) defines it.
    #[default]
    InvalidClient,
    /// 401 with `unauthorized_client`, as the token endpoint of Keycloak 26.8.2 answers. The
    /// introspection endpoint answers `invalid_client` there too.
    UnauthorizedClient,
}

impl MockOidcServer {
    /// Registers a client that must authenticate with `auth`, and only with `auth`, for every
    /// grant and for introspection.
    ///
    /// The `client_credentials` grant issues tokens for `audience`. A public client gets
    /// `unauthorized_client` for that grant. Clients that are not registered can still use the
    /// `authorization_code` and `refresh_token` grants without authentication. Registering a
    /// client again replaces it.
    ///
    /// # Errors
    ///
    /// Returns [`JwtFixtureError::InvalidClientCredentials`] when the client ID, the audience or
    /// a value in `auth` is empty.
    pub fn register_client(
        &self,
        client_id: impl Into<String>,
        auth: MockClientAuth,
        audience: impl Into<String>,
    ) -> Result<(), JwtFixtureError> {
        let method = match auth {
            MockClientAuth::None => Method::Public,
            MockClientAuth::ClientSecretBasic { client_secret } => {
                Method::Secret(Placement::Basic, Secrets::new(&client_secret)?)
            }
            MockClientAuth::ClientSecretPost { client_secret } => {
                Method::Secret(Placement::Post, Secrets::new(&client_secret)?)
            }
            MockClientAuth::ClientAssertion { issuer, subject } => {
                if issuer.is_empty() || subject.is_empty() {
                    return Err(JwtFixtureError::InvalidClientCredentials);
                }
                Method::Assertion { issuer, subject }
            }
        };
        self.insert_client(client_id.into(), audience.into(), method)
    }

    /// Registers a confidential test client for the `client_credentials` grant.
    ///
    /// The token endpoint accepts HTTP Basic authentication or form `client_id` and
    /// `client_secret`. Issued tokens use the client ID as their subject, carry `azp`
    /// and `client_id`, and have the supplied audience and a five-minute lifetime.
    /// No refresh token is issued. Registering the same client again replaces its secret.
    /// The other grants do not ask this client for its secret. Use [`Self::register_client`]
    /// for a client that must authenticate everywhere.
    ///
    /// # Errors
    ///
    /// Returns [`JwtFixtureError::InvalidClientCredentials`] when the client ID,
    /// secret or audience is empty.
    pub fn register_client_credentials(
        &self,
        client_id: impl Into<String>,
        client_secret: impl Into<String>,
        audience: impl Into<String>,
    ) -> Result<(), JwtFixtureError> {
        let secrets = Secrets::new(&client_secret.into())?;
        self.insert_client(
            client_id.into(),
            audience.into(),
            Method::Secret(Placement::Either, secrets),
        )
    }

    /// Accepts client assertions that `issuer` signed with a key published at `jwks_url`.
    ///
    /// The token and introspection endpoints check the signature, issuer, audience, subject and
    /// expiry of an assertion. The audience must be [`MockOidcServer::issuer`] and no clock
    /// difference is allowed. Another [`MockOidcServer`] can play the issuer. Discovery lists
    /// `private_key_jwt` from now on.
    ///
    /// # Errors
    ///
    /// Returns [`JwtFixtureError::InvalidClientCredentials`] when `issuer` or `jwks_url` is not
    /// a usable URL.
    pub fn trust_assertion_issuer(
        &self,
        issuer: &str,
        jwks_url: &str,
    ) -> Result<(), JwtFixtureError> {
        let config = OidcConfig::new(issuer, self.issuer())
            .map_err(|_| JwtFixtureError::InvalidClientCredentials)?
            .with_clock_skew(Duration::ZERO);
        let verifier = OidcVerifier::from_jwks_uri(config, jwks_url)
            .map_err(|_| JwtFixtureError::InvalidClientCredentials)?;
        self.state
            .registry
            .assertion_issuers
            .write()
            .expect("mock assertion issuer lock")
            .insert(issuer.to_owned(), verifier);
        Ok(())
    }

    /// Replaces a client's secret. The server refuses the previous secret at once.
    ///
    /// # Errors
    ///
    /// Returns [`JwtFixtureError::InvalidClientCredentials`] when `client_secret` is empty or
    /// `client_id` is not registered with a secret.
    pub fn rotate_client_secret(
        &self,
        client_id: &str,
        client_secret: &str,
    ) -> Result<(), JwtFixtureError> {
        let next = Secrets::new(client_secret)?;
        self.update_secrets(client_id, |secrets| *secrets = next)
    }

    /// Replaces a client's secret. The server also accepts the previous one until
    /// [`Self::retire_previous_client_secret`] or the next rotation.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::rotate_client_secret`].
    pub fn rotate_client_secret_with_overlap(
        &self,
        client_id: &str,
        client_secret: &str,
    ) -> Result<(), JwtFixtureError> {
        let next = Secrets::new(client_secret)?;
        self.update_secrets(client_id, |secrets| {
            secrets.previous = Some(secrets.current);
            secrets.current = next.current;
        })
    }

    /// Ends the overlap of [`Self::rotate_client_secret_with_overlap`].
    ///
    /// # Errors
    ///
    /// Returns [`JwtFixtureError::InvalidClientCredentials`] when `client_id` is not registered
    /// with a secret.
    pub fn retire_previous_client_secret(&self, client_id: &str) -> Result<(), JwtFixtureError> {
        self.update_secrets(client_id, |secrets| secrets.previous = None)
    }

    /// Chooses the token endpoint's answer to a wrong client secret.
    pub fn set_wrong_secret_answer(&self, answer: MockWrongSecretAnswer) {
        *self
            .state
            .registry
            .wrong_secret_answer
            .write()
            .expect("mock answer lock") = answer;
    }

    fn insert_client(
        &self,
        client_id: String,
        audience: String,
        method: Method,
    ) -> Result<(), JwtFixtureError> {
        if client_id.is_empty() || audience.is_empty() {
            return Err(JwtFixtureError::InvalidClientCredentials);
        }
        self.state
            .registry
            .clients
            .write()
            .expect("mock client lock")
            .insert(client_id, MockClient { audience, method });
        Ok(())
    }

    fn update_secrets(
        &self,
        client_id: &str,
        update: impl FnOnce(&mut Secrets),
    ) -> Result<(), JwtFixtureError> {
        let mut clients = self
            .state
            .registry
            .clients
            .write()
            .expect("mock client lock");
        match clients.get_mut(client_id).map(|client| &mut client.method) {
            Some(Method::Secret(_, secrets)) => {
                update(secrets);
                Ok(())
            }
            _ => Err(JwtFixtureError::InvalidClientCredentials),
        }
    }
}

#[derive(Default)]
pub(super) struct ClientRegistry {
    clients: RwLock<BTreeMap<String, MockClient>>,
    assertion_issuers: RwLock<BTreeMap<String, OidcVerifier>>,
    wrong_secret_answer: RwLock<MockWrongSecretAnswer>,
}

impl ClientRegistry {
    pub(super) fn trusts_assertions(&self) -> bool {
        !self
            .assertion_issuers
            .read()
            .expect("mock assertion issuer lock")
            .is_empty()
    }

    pub(super) fn wrong_secret_answer(&self) -> MockWrongSecretAnswer {
        *self.wrong_secret_answer.read().expect("mock answer lock")
    }

    pub(super) fn must_authenticate(&self, client_id: &str) -> bool {
        matches!(
            self.client(client_id).map(|client| client.method),
            Some(Method::Secret(Placement::Basic | Placement::Post, _) | Method::Assertion { .. })
        )
    }

    fn client(&self, client_id: &str) -> Option<MockClient> {
        self.clients
            .read()
            .expect("mock client lock")
            .get(client_id)
            .cloned()
    }

    fn client_of_subject(&self, issuer: &str, subject: &str) -> Option<(String, MockClient)> {
        self.clients
            .read()
            .expect("mock client lock")
            .iter()
            .find(|(_, client)| client.method.accepts_assertion_of(issuer, subject))
            .map(|(client_id, client)| (client_id.clone(), client.clone()))
    }
}

#[derive(Clone)]
struct MockClient {
    audience: String,
    method: Method,
}

#[derive(Clone)]
enum Method {
    Public,
    Secret(Placement, Secrets),
    Assertion { issuer: String, subject: String },
}

impl Method {
    fn accepts_assertion_of(&self, expected_issuer: &str, expected_subject: &str) -> bool {
        matches!(self, Self::Assertion { issuer, subject }
            if issuer == expected_issuer && subject == expected_subject)
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Placement {
    Basic,
    Post,
    Either,
}

#[derive(Clone)]
struct Secrets {
    current: digest::Digest,
    previous: Option<digest::Digest>,
}

impl Secrets {
    fn new(secret: &str) -> Result<Self, JwtFixtureError> {
        if secret.is_empty() {
            return Err(JwtFixtureError::InvalidClientCredentials);
        }
        Ok(Self {
            current: digest::digest(&digest::SHA256, secret.as_bytes()),
            previous: None,
        })
    }

    fn accept(&self, secret: &str) -> bool {
        let presented = digest::digest(&digest::SHA256, secret.as_bytes());
        [Some(self.current), self.previous]
            .into_iter()
            .flatten()
            .any(|known| constant_time_eq(known.as_ref(), presented.as_ref()))
    }
}

#[derive(Default, serde::Deserialize)]
pub(super) struct ClientFields {
    pub(super) client_id: Option<String>,
    client_secret: Option<String>,
    client_assertion_type: Option<String>,
    client_assertion: Option<String>,
}

pub(super) enum Caller {
    /// A registered client that passed its check.
    Client { client_id: String, audience: String },
    /// A registered public client.
    Public { client_id: String },
    /// A caller the registry does not know, or does not ask for a credential.
    Unchecked { client_id: Option<String> },
}

impl Caller {
    pub(super) fn client_id(&self) -> Option<&str> {
        match self {
            Self::Client { client_id, .. } | Self::Public { client_id } => Some(client_id),
            Self::Unchecked { client_id } => client_id.as_deref(),
        }
    }
}

pub(super) enum Refusal {
    Client,
    Secret,
}

enum Presented {
    Nothing {
        client_id: Option<String>,
    },
    Secret {
        placement: Placement,
        client_id: String,
        secret: String,
    },
    Assertion {
        client_id: Option<String>,
        assertion: String,
    },
}

pub(super) async fn authenticate(
    state: &MockState,
    headers: &HeaderMap,
    fields: &ClientFields,
) -> Result<Caller, Refusal> {
    match presented(headers, fields).ok_or(Refusal::Client)? {
        Presented::Nothing { client_id } => without_credential(state, client_id),
        Presented::Secret {
            placement,
            client_id,
            secret,
        } => with_secret(state, placement, client_id, &secret),
        Presented::Assertion {
            client_id,
            assertion,
        } => with_assertion(state, client_id, &assertion).await,
    }
}

fn presented(headers: &HeaderMap, fields: &ClientFields) -> Option<Presented> {
    let client_id = fields.client_id.clone();
    let asserts = fields.client_assertion.is_some() || fields.client_assertion_type.is_some();
    match (headers.get(AUTHORIZATION), &fields.client_secret) {
        (Some(authorization), None) if client_id.is_none() && !asserts => {
            let (client_id, secret) = basic_credentials(authorization.to_str().ok()?)?;
            Some(Presented::Secret {
                placement: Placement::Basic,
                client_id,
                secret,
            })
        }
        (None, Some(secret)) if !asserts => Some(Presented::Secret {
            placement: Placement::Post,
            client_id: client_id?,
            secret: secret.clone(),
        }),
        (None, None) if asserts => {
            if fields.client_assertion_type.as_deref() != Some(JWT_BEARER) {
                return None;
            }
            Some(Presented::Assertion {
                client_id,
                assertion: fields.client_assertion.clone()?,
            })
        }
        (None, None) => Some(Presented::Nothing { client_id }),
        _ => None,
    }
}

fn basic_credentials(authorization: &str) -> Option<(String, String)> {
    let (scheme, encoded) = authorization.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("Basic") {
        return None;
    }
    let decoded = String::from_utf8(STANDARD.decode(encoded).ok()?).ok()?;
    let (client_id, secret) = decoded.split_once(':')?;
    Some((form_decode(client_id)?, form_decode(secret)?))
}

/// Both parts of the header are form-encoded (RFC 6749, section 2.3.1).
fn form_decode(value: &str) -> Option<String> {
    let pairs: Vec<(String, String)> = serde_html_form::from_str(&format!("value={value}")).ok()?;
    let [(_, decoded)] = <[_; 1]>::try_from(pairs).ok()?;
    Some(decoded)
}

fn without_credential(state: &MockState, client_id: Option<String>) -> Result<Caller, Refusal> {
    let Some(id) = client_id else {
        return Ok(Caller::Unchecked { client_id: None });
    };
    match state.registry.client(&id).map(|client| client.method) {
        Some(Method::Public) => Ok(Caller::Public { client_id: id }),
        None | Some(Method::Secret(Placement::Either, _)) => Ok(Caller::Unchecked {
            client_id: Some(id),
        }),
        Some(_) => Err(Refusal::Client),
    }
}

fn with_secret(
    state: &MockState,
    placement: Placement,
    client_id: String,
    secret: &str,
) -> Result<Caller, Refusal> {
    let Some(client) = state.registry.client(&client_id) else {
        return Ok(Caller::Unchecked {
            client_id: Some(client_id),
        });
    };
    match client.method {
        Method::Secret(expected, secrets)
            if expected == placement || expected == Placement::Either =>
        {
            if !secrets.accept(secret) {
                return Err(Refusal::Secret);
            }
            Ok(Caller::Client {
                client_id,
                audience: client.audience,
            })
        }
        _ => Err(Refusal::Client),
    }
}

async fn with_assertion(
    state: &MockState,
    client_id: Option<String>,
    assertion: &str,
) -> Result<Caller, Refusal> {
    let issuers = state
        .registry
        .assertion_issuers
        .read()
        .expect("mock assertion issuer lock")
        .clone();
    for (issuer, verifier) in issuers {
        let Ok(principal) = verifier.verify(assertion).await else {
            continue;
        };
        let (registered, client) = state
            .registry
            .client_of_subject(&issuer, principal.subject())
            .ok_or(Refusal::Client)?;
        if client_id.is_some_and(|sent| sent != registered) {
            return Err(Refusal::Client);
        }
        return Ok(Caller::Client {
            client_id: registered,
            audience: client.audience,
        });
    }
    Err(Refusal::Client)
}
