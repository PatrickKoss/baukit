//! `OAuthClient` against the pinned Keycloak, with client secrets and no Kubernetes.
#![cfg(test)]

use std::{error::Error, fs, path::Path};

use axum::http::StatusCode;
use baukit_auth::client_auth::{ClientAuth, OAuthClient, OAuthClientError};
use baukit_config::{
    BaukitConfig, ConfigLoader, Environment, LiveSecret, Secret, Validate, ValidationErrors,
};
use baukit_egress::{AddressPolicy, EgressOptions, GuardedClient};
use baukit_test::KeycloakTestContainer;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tempfile::TempDir;
use url::Url;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const REALM: &str = "client-auth";
const METHODS: [&str; 2] = ["client_secret_basic", "client_secret_post"];
/// Form encoding changes every special character here.
const SECRET: &str = "p@ss w%+\u{fc}";
const ROTATED_SECRET: &str = "r0tated &=%+\u{fc}";
const USERNAME: &str = "alice";
const PASSWORD: &str = "alice-password";
const METHOD_FILE: &str = "OAUTH_APP__IDP__METHOD";
const SECRET_FILE: &str = "OAUTH_APP__IDP__CLIENT_SECRET";

/// One confidential client per method. Keycloak accepts only that method from it.
fn realm() -> Value {
    let clients: Vec<Value> = METHODS
        .iter()
        .map(|method| {
            json!({
                "clientId": method,
                "enabled": true,
                "publicClient": false,
                "secret": SECRET,
                "standardFlowEnabled": false,
                "directAccessGrantsEnabled": true,
                "serviceAccountsEnabled": true,
                "attributes": {"client.secret.authentication.allowed.method": method},
                "protocolMappers": [{
                    "name": "self audience",
                    "protocol": "openid-connect",
                    "protocolMapper": "oidc-audience-mapper",
                    "config": {
                        "included.client.audience": method,
                        "access.token.claim": "true"
                    }
                }]
            })
        })
        .collect();
    json!({
        "realm": REALM,
        "enabled": true,
        "sslRequired": "none",
        "clients": clients,
        "users": [{
            "username": USERNAME,
            "firstName": "Alice",
            "lastName": "Test",
            "email": "alice@example.test",
            "emailVerified": true,
            "enabled": true,
            "credentials": [{"type": "password", "value": PASSWORD, "temporary": false}]
        }]
    })
}

#[derive(Debug, Default, Deserialize, Serialize)]
struct Product {
    #[serde(skip_serializing)]
    idp: Option<ClientAuth>,
}

impl Validate for Product {
    fn validate(&self) -> Result<(), ValidationErrors> {
        Ok(())
    }
}

fn oauth_client(client_id: &str, auth: ClientAuth) -> TestResult<OAuthClient> {
    let options = EgressOptions::default()
        .with_policy(AddressPolicy::AllowLoopback)
        .with_error_body_limit(4096)?;
    Ok(OAuthClient::new(
        GuardedClient::new("keycloak", options)?,
        client_id,
        auth,
    )?)
}

/// A client that reads its secret from a file, as a deployed service does.
fn deployed_client(method: &str, directory: &Path) -> TestResult<OAuthClient> {
    fs::write(directory.join(METHOD_FILE), method)?;
    write_secret(directory, SECRET)?;
    let (config, _): (BaukitConfig<Product>, _) =
        ConfigLoader::new("oauth-app", Environment::Production)?
            .secrets_dir(directory)
            .load_reloadable()?;
    let auth = config.product.idp.ok_or("client authentication")?;
    assert_eq!(auth.method(), method);
    oauth_client(method, auth)
}

fn write_secret(directory: &Path, secret: &str) -> TestResult {
    let next = directory.join("next");
    fs::write(&next, secret)?;
    fs::rename(next, directory.join(SECRET_FILE))?;
    Ok(())
}

struct Endpoints {
    token: Url,
    introspection: Url,
}

async fn post(client: &OAuthClient, url: &Url, fields: &[(&str, &str)]) -> TestResult<Value> {
    let response = client.post_form(url, fields).await?;
    Ok(serde_json::from_slice(response.body())?)
}

fn text<'a>(body: &'a Value, field: &str) -> TestResult<&'a str> {
    body[field]
        .as_str()
        .ok_or_else(|| format!("the response has no {field}").into())
}

async fn assert_every_request_works(client: &OAuthClient, endpoints: &Endpoints) -> TestResult {
    let machine = post(
        client,
        &endpoints.token,
        &[("grant_type", "client_credentials")],
    )
    .await?;
    let session = post(
        client,
        &endpoints.token,
        &[
            ("grant_type", "password"),
            ("username", USERNAME),
            ("password", PASSWORD),
        ],
    )
    .await?;
    let refreshed = post(
        client,
        &endpoints.token,
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", text(&session, "refresh_token")?),
        ],
    )
    .await?;
    for tokens in [&machine, &refreshed] {
        let claims = post(
            client,
            &endpoints.introspection,
            &[("token", text(tokens, "access_token")?)],
        )
        .await?;
        assert_eq!(claims["active"], true);
        assert_eq!(claims["client_id"], client.client_id());
    }
    Ok(())
}

async fn assert_refused(client: &OAuthClient, endpoints: &Endpoints) {
    let requests: [(&Url, &[(&str, &str)]); 2] = [
        (&endpoints.token, &[("grant_type", "client_credentials")]),
        (&endpoints.introspection, &[("token", "any")]),
    ];
    for (url, fields) in requests {
        let outcome = client.post_form(url, fields).await;
        assert!(
            matches!(
                outcome,
                Err(OAuthClientError::ClientRefused {
                    status: StatusCode::UNAUTHORIZED
                })
            ),
            "{} at {url}: {:?}",
            client.client_id(),
            outcome.map(|response| response.status())
        );
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn both_secret_methods_work_and_survive_a_rotation_in_the_realm() -> TestResult {
    let keycloak = KeycloakTestContainer::start(REALM, serde_json::to_vec(&realm())?).await?;
    let endpoint = format!("{}/protocol/openid-connect/token", keycloak.issuer());
    let endpoints = Endpoints {
        token: Url::parse(&endpoint)?,
        introspection: Url::parse(&format!("{endpoint}/introspect"))?,
    };
    for method in METHODS {
        let directory = TempDir::new()?;
        let client = deployed_client(method, directory.path())?;
        assert_every_request_works(&client, &endpoints).await?;

        let client_secret = LiveSecret::fixed(Secret::new(SECRET.to_owned()));
        let other_method = if method == "client_secret_basic" {
            ClientAuth::ClientSecretPost { client_secret }
        } else {
            ClientAuth::ClientSecretBasic { client_secret }
        };
        assert_refused(&oauth_client(method, other_method)?, &endpoints).await;

        keycloak.set_client_secret(method, ROTATED_SECRET).await?;
        assert_refused(&client, &endpoints).await;

        write_secret(directory.path(), ROTATED_SECRET)?;
        assert_every_request_works(&client, &endpoints).await?;
    }
    Ok(())
}
