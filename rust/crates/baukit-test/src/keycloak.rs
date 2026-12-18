use std::{fmt, time::Duration};

use crate::InspectContainer as _;
use aws_lc_rs::digest;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::{
    StatusCode,
    header::{COOKIE, LOCATION, SET_COOKIE},
    redirect::Policy,
};
use serde::Deserialize;
use testcontainers::{
    ContainerAsync, GenericImage, ImageExt as _,
    core::{IntoContainerPort as _, WaitFor},
};
use thiserror::Error;

mod shared;

use shared::{SharedKeycloakRealm, request_admin_token};

const KEYCLOAK_IMAGE: &str = "quay.io/keycloak/keycloak";
const KEYCLOAK_TAG: &str =
    "26.8.2@sha256:c68e286cacd87b942ac1939a0a1481461109d6acd3a57dc496969a319a76bbf0";
const KEYCLOAK_PORT: u16 = 8080;
const IMPORT_PATH: &str = "/opt/keycloak/data/import/realm.json";
const ADMIN_USERNAME: &str = "admin";
const DEFAULT_SHARED_ADMIN_PASSWORD: &str = "baukit-test-admin";
const STARTUP_TIMEOUT: Duration = Duration::from_secs(180);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// Names a shared Keycloak server URL on which [`KeycloakTestContainer::start`] creates
/// a uniquely named realm per fixture instead of booting a new Keycloak container.
///
/// Fixtures that ask for [`KeycloakTestOptions::with_own_container`] still start their
/// own container.
pub const SHARED_KEYCLOAK_URL_VAR: &str = "BAUKIT_TEST_KEYCLOAK_URL";
/// Names the master-realm admin username for [`SHARED_KEYCLOAK_URL_VAR`]. Defaults to `admin`.
pub const SHARED_KEYCLOAK_ADMIN_USERNAME_VAR: &str = "BAUKIT_TEST_KEYCLOAK_ADMIN_USERNAME";
/// Names the master-realm admin password for [`SHARED_KEYCLOAK_URL_VAR`].
pub const SHARED_KEYCLOAK_ADMIN_PASSWORD_VAR: &str = "BAUKIT_TEST_KEYCLOAK_ADMIN_PASSWORD";

/// A disposable Keycloak (or an isolated realm on a shared Keycloak server) that imported
/// one realm export.
///
/// Keep this value alive while tokens are issued or verified. Dropping it
/// removes the container or deletes the temporary realm from the shared server.
pub struct KeycloakTestContainer {
    base_url: String,
    realm: String,
    admin_username: String,
    admin_password: String,
    _shared_realm: Option<SharedKeycloakRealm>,
    container: Option<ContainerAsync<GenericImage>>,
}

impl fmt::Debug for KeycloakTestContainer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("KeycloakTestContainer")
            .field("base_url", &self.base_url)
            .field("realm", &self.realm)
            .field("admin_username", &self.admin_username)
            .field("admin_password", &"<redacted>")
            .field("container", &self.container)
            .finish_non_exhaustive()
    }
}

/// Options for starting a disposable Keycloak fixture.
///
/// The default reuses the server named by [`SHARED_KEYCLOAK_URL_VAR`] with a uniquely
/// named realm when set, and starts a dedicated Keycloak container otherwise.
#[derive(Clone, Debug, Default)]
pub struct KeycloakTestOptions {
    own_container: bool,
    own_container_reason: Option<String>,
}

impl KeycloakTestOptions {
    /// Creates the default options.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts a dedicated container for this fixture even when [`SHARED_KEYCLOAK_URL_VAR`]
    /// names a shared server.
    ///
    /// Use it when the test stops, pauses or networks the container, or requires custom
    /// startup flags or themes.
    #[must_use]
    pub fn with_own_container(mut self, reason: impl Into<String>) -> Self {
        self.own_container = true;
        self.own_container_reason = Some(reason.into());
        self
    }

    const fn may_share(&self) -> bool {
        !self.own_container
    }

    /// Starts Keycloak with `realm_json` imported as a realm.
    ///
    /// When [`SHARED_KEYCLOAK_URL_VAR`] is set and [`Self::with_own_container`] was not
    /// requested, imports the JSON under a unique `baukit-test-<uuid>` realm name on the
    /// shared server and deletes that realm on drop. Use [`KeycloakTestContainer::issuer`]
    /// and [`KeycloakTestContainer::realm`] rather than hardcoding the input realm name.
    ///
    /// # Errors
    ///
    /// Returns [`KeycloakTestError::Container`] when Docker cannot start the image,
    /// [`KeycloakTestError::InvalidUrl`] when [`SHARED_KEYCLOAK_URL_VAR`] is invalid,
    /// [`KeycloakTestError::InvalidRealm`] when `realm_json` is not a JSON object,
    /// and [`KeycloakTestError::Http`] when creating the realm on the shared server fails.
    pub async fn start(
        self,
        realm: impl Into<String>,
        realm_json: impl Into<Vec<u8>>,
    ) -> Result<KeycloakTestContainer, KeycloakTestError> {
        let realm_json = realm_json.into();
        if self.may_share()
            && let Some(base_url) = non_empty_var(SHARED_KEYCLOAK_URL_VAR)
        {
            let admin_username = non_empty_var(SHARED_KEYCLOAK_ADMIN_USERNAME_VAR)
                .unwrap_or_else(|| ADMIN_USERNAME.to_owned());
            let admin_password = non_empty_var(SHARED_KEYCLOAK_ADMIN_PASSWORD_VAR)
                .unwrap_or_else(|| DEFAULT_SHARED_ADMIN_PASSWORD.to_owned());
            return Self::start_shared(&base_url, &admin_username, &admin_password, &realm_json)
                .await;
        }
        start_own_container(realm.into(), realm_json).await
    }

    async fn start_shared(
        base_url: &str,
        admin_username: &str,
        admin_password: &str,
        realm_json: &[u8],
    ) -> Result<KeycloakTestContainer, KeycloakTestError> {
        let shared =
            SharedKeycloakRealm::create(base_url, admin_username, admin_password, realm_json)
                .await?;
        Ok(KeycloakTestContainer {
            base_url: shared.base_url().to_owned(),
            realm: shared.realm().to_owned(),
            admin_username: shared.admin_username().to_owned(),
            admin_password: shared.admin_password().to_owned(),
            _shared_realm: Some(shared),
            container: None,
        })
    }
}

fn non_empty_var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

async fn start_own_container(
    realm: String,
    realm_json: Vec<u8>,
) -> Result<KeycloakTestContainer, KeycloakTestError> {
    let admin_password = uuid::Uuid::new_v4().simple().to_string();
    let container = crate::start_container_retrying(|| {
        Ok::<_, KeycloakTestError>(
            GenericImage::new(KEYCLOAK_IMAGE, KEYCLOAK_TAG)
                .with_exposed_port(KEYCLOAK_PORT.tcp())
                .with_wait_for(WaitFor::message_on_stdout("Listening on:"))
                .with_cmd(["start-dev", "--import-realm"])
                .with_env_var("KC_HOSTNAME_STRICT", "false")
                .with_env_var("KC_BOOTSTRAP_ADMIN_USERNAME", ADMIN_USERNAME)
                .with_env_var("KC_BOOTSTRAP_ADMIN_PASSWORD", &admin_password)
                .with_copy_to(IMPORT_PATH, realm_json.clone())
                .with_labels(crate::container_labels())
                .with_startup_timeout(STARTUP_TIMEOUT),
        )
    })
    .await?;
    let port = container
        .inspect_host_port_ipv4(KEYCLOAK_PORT.tcp())
        .await?;
    Ok(KeycloakTestContainer {
        base_url: format!("http://127.0.0.1:{port}"),
        realm,
        admin_username: ADMIN_USERNAME.to_owned(),
        admin_password,
        _shared_realm: None,
        container: Some(container),
    })
}

/// One user's PKCE authorization-code login against a public client.
///
/// Debug output redacts the password.
#[derive(Clone)]
pub struct KeycloakLogin<'a> {
    /// Public client that has the authorization-code flow and PKCE S256.
    pub client_id: &'a str,
    /// A redirect URI registered on that client. It is never contacted.
    pub redirect_uri: &'a str,
    /// Username of an imported user.
    pub username: &'a str,
    /// That user's password.
    pub password: &'a str,
    /// Space-separated scopes to request.
    pub scope: &'a str,
}

impl fmt::Debug for KeycloakLogin<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("KeycloakLogin")
            .field("client_id", &self.client_id)
            .field("redirect_uri", &self.redirect_uri)
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .field("scope", &self.scope)
            .finish()
    }
}

#[derive(Deserialize)]
struct RealmUser {
    id: String,
}

impl KeycloakTestContainer {
    /// Starts Keycloak with `realm_json` imported as realm `realm`.
    ///
    /// Reuses [`SHARED_KEYCLOAK_URL_VAR`] with a uniquely named realm when set.
    /// Always read [`Self::issuer`] and [`Self::realm`] rather than hardcoding `realm`.
    ///
    /// # Errors
    ///
    /// Fails like [`KeycloakTestOptions::start`].
    pub async fn start(
        realm: impl Into<String>,
        realm_json: impl Into<Vec<u8>>,
    ) -> Result<Self, KeycloakTestError> {
        KeycloakTestOptions::new().start(realm, realm_json).await
    }

    /// Returns Keycloak's root URL, which the admin API hangs off.
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Returns the actual realm name imported into Keycloak.
    ///
    /// On a shared server named by [`SHARED_KEYCLOAK_URL_VAR`], this is a unique
    /// `baukit-test-<uuid>` name; on a dedicated container it is the caller's realm name.
    #[must_use]
    pub fn realm(&self) -> &str {
        &self.realm
    }

    /// Returns the underlying Testcontainers guard, or `None` when using
    /// [`SHARED_KEYCLOAK_URL_VAR`].
    #[must_use]
    pub const fn container(&self) -> Option<&ContainerAsync<GenericImage>> {
        self.container.as_ref()
    }

    /// Returns the issuer Keycloak writes into tokens for the imported realm.
    #[must_use]
    pub fn issuer(&self) -> String {
        format!("{}/realms/{}", self.base_url, self.realm)
    }

    /// Returns the realm's signing-key endpoint.
    #[must_use]
    pub fn jwks_uri(&self) -> String {
        format!("{}/protocol/openid-connect/certs", self.issuer())
    }

    /// Sets the secret of a confidential client through the admin API.
    ///
    /// Keycloak refuses the previous secret at once.
    ///
    /// # Errors
    ///
    /// Returns [`KeycloakTestError::Http`] when a request to Keycloak fails and
    /// [`KeycloakTestError::UnknownClient`] when the realm has no client `client_id`.
    pub async fn set_client_secret(
        &self,
        client_id: &str,
        client_secret: &str,
    ) -> Result<(), KeycloakTestError> {
        let http = crate::test_http_client().timeout(REQUEST_TIMEOUT).build()?;
        let token = self.admin_token(&http).await?;
        let clients_url = format!("{}/admin/realms/{}/clients", self.base_url, self.realm);
        let search = reqwest::Url::parse_with_params(&clients_url, [("clientId", client_id)])
            .map_err(|_| KeycloakTestError::Login("admin URL is invalid"))?;
        let clients: Vec<serde_json::Value> = http
            .get(search)
            .bearer_auth(&token)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let unknown = || KeycloakTestError::UnknownClient(client_id.to_owned());
        let mut client = clients
            .into_iter()
            .find(|client| client["clientId"] == client_id)
            .ok_or_else(unknown)?;
        let id = client["id"].as_str().ok_or_else(unknown)?.to_owned();
        client["secret"] = client_secret.into();
        http.put(format!("{clients_url}/{id}"))
            .bearer_auth(&token)
            .json(&client)
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }

    /// Looks a user up by exact username and returns its ID, the `sub` of its tokens.
    ///
    /// Returns `None` when the realm has no such user.
    ///
    /// # Errors
    ///
    /// Returns [`KeycloakTestError::Http`] when a request to Keycloak fails.
    pub async fn user_id(&self, username: &str) -> Result<Option<String>, KeycloakTestError> {
        let http = crate::test_http_client().timeout(REQUEST_TIMEOUT).build()?;
        let token = self.admin_token(&http).await?;
        let search = reqwest::Url::parse_with_params(
            &format!("{}/admin/realms/{}/users", self.base_url, self.realm),
            [("username", username), ("exact", "true")],
        )
        .map_err(|_| KeycloakTestError::Login("admin URL is invalid"))?;
        let users: Vec<RealmUser> = http
            .get(search)
            .bearer_auth(token)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(users.into_iter().next().map(|user| user.id))
    }

    async fn admin_token(&self, http: &reqwest::Client) -> Result<String, KeycloakTestError> {
        request_admin_token(
            http,
            &self.base_url,
            &self.admin_username,
            &self.admin_password,
        )
        .await
    }

    /// Signs a user in through the login form and returns the access token.
    ///
    /// # Errors
    ///
    /// Returns [`KeycloakTestError::Http`] when a request to Keycloak fails and
    /// [`KeycloakTestError::Login`] when the login form, redirect or code exchange
    /// does not produce an access token.
    pub async fn access_token(
        &self,
        login: &KeycloakLogin<'_>,
    ) -> Result<String, KeycloakTestError> {
        let client = crate::test_http_client()
            .redirect(Policy::none())
            .timeout(REQUEST_TIMEOUT)
            .build()?;
        let verifier = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let challenge =
            URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, verifier.as_bytes()));
        let state = uuid::Uuid::new_v4().simple().to_string();
        let endpoint = format!("{}/protocol/openid-connect", self.issuer());
        let authorization = authorization_url(&endpoint, login, &state, &challenge)?;
        let page = client.get(authorization).send().await?;
        let cookies = page
            .headers()
            .get_all(SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok()?.split(';').next())
            .collect::<Vec<_>>()
            .join("; ");
        let body = page.text().await?;
        let action = login_form_action(&body)?;
        let callback = client
            .post(action)
            .header(COOKIE, cookies)
            .form(&[
                ("username", login.username),
                ("password", login.password),
                ("credentialId", ""),
            ])
            .send()
            .await?;
        if callback.status() != StatusCode::FOUND {
            return Err(KeycloakTestError::Login("login did not redirect"));
        }
        let code = callback_code(&callback, &state)?;
        let tokens: serde_json::Value = client
            .post(format!("{endpoint}/token"))
            .form(&[
                ("grant_type", "authorization_code"),
                ("client_id", login.client_id),
                ("redirect_uri", login.redirect_uri),
                ("code", code.as_str()),
                ("code_verifier", verifier.as_str()),
            ])
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        tokens["access_token"]
            .as_str()
            .map(str::to_owned)
            .ok_or(KeycloakTestError::Login(
                "token response has no access token",
            ))
    }
}

fn authorization_url(
    endpoint: &str,
    login: &KeycloakLogin<'_>,
    state: &str,
    challenge: &str,
) -> Result<reqwest::Url, KeycloakTestError> {
    reqwest::Url::parse_with_params(
        &format!("{endpoint}/auth"),
        [
            ("client_id", login.client_id),
            ("redirect_uri", login.redirect_uri),
            ("response_type", "code"),
            ("scope", login.scope),
            ("state", state),
            ("code_challenge", challenge),
            ("code_challenge_method", "S256"),
        ],
    )
    .map_err(|_| KeycloakTestError::Login("authorization URL is invalid"))
}

fn callback_code(callback: &reqwest::Response, state: &str) -> Result<String, KeycloakTestError> {
    let location = callback
        .headers()
        .get(LOCATION)
        .and_then(|value| value.to_str().ok())
        .ok_or(KeycloakTestError::Login("login redirect has no location"))?;
    let location = reqwest::Url::parse(location)
        .map_err(|_| KeycloakTestError::Login("login redirect is not a URL"))?;
    let parameter = |name: &str| {
        location
            .query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    };
    if parameter("state").as_deref() != Some(state) {
        return Err(KeycloakTestError::Login("state did not match"));
    }
    parameter("code").ok_or(KeycloakTestError::Login("callback has no code"))
}

fn login_form_action(page: &str) -> Result<String, KeycloakTestError> {
    let form = page
        .find("id=\"kc-form-login\"")
        .and_then(|start| page[..start].rfind("<form").map(|form| &page[form..]))
        .ok_or(KeycloakTestError::Login("login form was not found"))?;
    let action = form
        .split_once("action=\"")
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(action, _)| action.replace("&amp;", "&"))
        .ok_or(KeycloakTestError::Login("login form has no action"))?;
    Ok(action)
}

/// Failure to start the Keycloak fixture or sign a user in.
#[derive(Debug, Error)]
pub enum KeycloakTestError {
    /// Testcontainers could not start or inspect Keycloak.
    #[error("could not start Keycloak test container: {0}")]
    Container(#[from] testcontainers::TestcontainersError),
    /// An HTTP request to Keycloak failed.
    #[error("Keycloak request failed: {0}")]
    Http(#[from] reqwest::Error),
    /// The login flow did not produce an authorization code or token.
    #[error("Keycloak login failed: {0}")]
    Login(&'static str),
    /// The realm has no client with this ID.
    #[error("Keycloak realm has no client `{0}`")]
    UnknownClient(String),
    /// The shared Keycloak base URL is missing a valid HTTP/HTTPS origin.
    #[error("invalid Keycloak test base URL")]
    InvalidUrl,
    /// The realm export bytes could not be parsed as a JSON object.
    #[error("invalid Keycloak realm export: {0}")]
    InvalidRealm(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_fixtures_that_need_no_container_may_share_a_server() {
        assert!(KeycloakTestOptions::new().may_share());
        assert!(
            !KeycloakTestOptions::new()
                .with_own_container("requires custom theme")
                .may_share()
        );
    }

    #[test]
    fn login_form_action_is_unescaped() -> Result<(), KeycloakTestError> {
        let page = r#"<div><form id="kc-form-login" class="x" action="http://kc/a?b=1&amp;c=2" method="post"></form></div>"#;
        assert_eq!(login_form_action(page)?, "http://kc/a?b=1&c=2");
        assert!(login_form_action("<form action=\"x\"></form>").is_err());
        Ok(())
    }

    #[test]
    fn login_debug_redacts_password() {
        let login = KeycloakLogin {
            client_id: "web",
            redirect_uri: "http://localhost/callback",
            username: "alice",
            password: "hunter2-password",
            scope: "openid",
        };

        let debug = format!("{login:?}");

        assert!(!debug.contains("hunter2-password"));
        assert!(debug.contains("alice"));
        assert!(debug.contains("<redacted>"));
    }
}
