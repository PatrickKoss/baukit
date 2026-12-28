//! `MockOidcServer` checks registered clients, driven by the production `OAuthClient`.
#![cfg(test)]

use std::{error::Error, path::Path, time::Duration};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use baukit_auth::client_auth::{ClientAuth, OAuthClient, OAuthClientError, OAuthErrorCode};
use baukit_config::{LiveSecret, Secret};
use baukit_egress::{AddressPolicy, EgressOptions, GuardedClient};
use baukit_test::{JwtClaims, MockClientAuth, MockOidcServer, MockWrongSecretAnswer, hs256_token};
use reqwest::StatusCode;
use serde_json::Value;
use tempfile::TempDir;
use url::Url;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
const REDIRECT: &str = "https://app.example/callback";
const CLIENT_ID: &str = "app one:1";
const SECRET: &str = "p@ss w%+\u{fc}";
const AUDIENCE: &str = "orders";
const SUBJECT: &str = "system:serviceaccount:shop:api";
const GRANT: &[(&str, &str)] = &[("grant_type", "client_credentials")];

fn payload(token: &str) -> TestResult<Value> {
    let payload = token.split('.').nth(1).ok_or("no payload")?;
    Ok(serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload)?)?)
}

fn basic(secret: &str) -> ClientAuth {
    ClientAuth::ClientSecretBasic {
        client_secret: LiveSecret::fixed(Secret::new(secret.to_owned())),
    }
}

fn post(secret: &str) -> ClientAuth {
    ClientAuth::ClientSecretPost {
        client_secret: LiveSecret::fixed(Secret::new(secret.to_owned())),
    }
}

fn assertion_file(directory: &TempDir, token: &str) -> TestResult<ClientAuth> {
    let path = directory.path().join("token");
    std::fs::write(&path, token)?;
    Ok(ClientAuth::ClientAssertionFile { path })
}

fn client(auth: ClientAuth) -> TestResult<OAuthClient> {
    let options = EgressOptions::default()
        .with_policy(AddressPolicy::AllowLoopback)
        .with_error_body_limit(4096)?;
    Ok(OAuthClient::new(
        GuardedClient::new("idp", options)?,
        CLIENT_ID,
        auth,
    )?)
}

fn endpoint(server: &MockOidcServer, path: &str) -> TestResult<Url> {
    Ok(Url::parse(&format!(
        "{}/protocol/openid-connect/{path}",
        server.issuer()
    ))?)
}

async fn tokens(
    server: &MockOidcServer,
    client: &OAuthClient,
    fields: &[(&str, &str)],
) -> Result<Value, Box<dyn Error>> {
    let response = client
        .post_form(&endpoint(server, "token")?, fields)
        .await?;
    Ok(serde_json::from_slice(response.body())?)
}

async fn introspect(
    server: &MockOidcServer,
    client: &OAuthClient,
    token: &str,
) -> Result<Value, Box<dyn Error>> {
    let response = client
        .post_form(&endpoint(server, "token/introspect")?, &[("token", token)])
        .await?;
    Ok(serde_json::from_slice(response.body())?)
}

async fn assert_refused_everywhere(server: &MockOidcServer, auth: ClientAuth) -> TestResult {
    let client = client(auth)?;
    let code = server.issue_authorization_code("user", CLIENT_ID, REDIRECT, CHALLENGE)?;
    let requests: [(&str, &[(&str, &str)]); 4] = [
        ("token", GRANT),
        (
            "token",
            &[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", REDIRECT),
                ("code_verifier", VERIFIER),
            ],
        ),
        (
            "token",
            &[("grant_type", "refresh_token"), ("refresh_token", "any")],
        ),
        ("token/introspect", &[("token", "any")]),
    ];
    for (path, fields) in requests {
        let outcome = client.post_form(&endpoint(server, path)?, fields).await;
        assert!(
            matches!(
                outcome,
                Err(OAuthClientError::ClientRefused {
                    status: StatusCode::UNAUTHORIZED
                })
            ),
            "{path} {fields:?}: {outcome:?}"
        );
    }
    Ok(())
}

struct Cluster {
    issuer: MockOidcServer,
    directory: TempDir,
}

impl Cluster {
    async fn start(server: &MockOidcServer) -> TestResult<Self> {
        let issuer = MockOidcServer::start().await?;
        server.trust_assertion_issuer(issuer.issuer(), issuer.jwks_url())?;
        server.register_client(
            CLIENT_ID,
            MockClientAuth::ClientAssertion {
                issuer: issuer.issuer().to_owned(),
                subject: SUBJECT.to_owned(),
            },
            AUDIENCE,
        )?;
        Ok(Self {
            issuer,
            directory: TempDir::new()?,
        })
    }

    fn claims(&self, server: &MockOidcServer) -> TestResult<JwtClaims> {
        Ok(self
            .issuer
            .claims(SUBJECT, server.issuer(), Duration::from_secs(60))?)
    }

    fn assertion(&self, claims: &JwtClaims) -> TestResult<ClientAuth> {
        assertion_file(&self.directory, &self.issuer.mint(claims)?)
    }
}

#[tokio::test]
async fn each_method_works_for_every_grant_and_for_introspection() -> TestResult {
    let server = MockOidcServer::start().await?;
    let cluster = Cluster::start(&server).await?;
    let assertion = cluster.assertion(&cluster.claims(&server)?)?;
    let registered_assertion = MockClientAuth::ClientAssertion {
        issuer: cluster.issuer.issuer().to_owned(),
        subject: SUBJECT.to_owned(),
    };
    let cases = [
        (
            MockClientAuth::ClientSecretBasic {
                client_secret: SECRET.to_owned(),
            },
            basic(SECRET),
        ),
        (
            MockClientAuth::ClientSecretPost {
                client_secret: SECRET.to_owned(),
            },
            post(SECRET),
        ),
        (registered_assertion, assertion),
    ];
    for (registered, auth) in cases {
        let method = auth.method();
        server.register_client(CLIENT_ID, registered, AUDIENCE)?;
        let client = client(auth)?;

        let machine = tokens(&server, &client, GRANT).await?;
        let access = machine["access_token"].as_str().ok_or("access token")?;
        let claims = introspect(&server, &client, access).await?;
        assert_eq!(claims["active"], true, "{method}");
        assert_eq!(claims["aud"], AUDIENCE, "{method}");
        assert_eq!(claims["client_id"], CLIENT_ID, "{method}");

        let code = server.issue_authorization_code("user", CLIENT_ID, REDIRECT, CHALLENGE)?;
        let session = tokens(
            &server,
            &client,
            &[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", REDIRECT),
                ("code_verifier", VERIFIER),
            ],
        )
        .await?;
        let refresh = session["refresh_token"].as_str().ok_or("refresh token")?;
        let refreshed = tokens(
            &server,
            &client,
            &[("grant_type", "refresh_token"), ("refresh_token", refresh)],
        )
        .await?;
        assert!(refreshed["access_token"].is_string(), "{method}");
        assert_eq!(introspect(&server, &client, refresh).await?["active"], true);

        assert!(
            server.refresh_session(refresh).await.is_err(),
            "{method}: a refresh without the credential"
        );
    }
    Ok(())
}

#[tokio::test]
async fn only_the_registered_method_is_accepted() -> TestResult {
    let server = MockOidcServer::start().await?;
    let cluster = Cluster::start(&server).await?;
    let assertion = cluster.assertion(&cluster.claims(&server)?)?;
    for auth in [ClientAuth::None, basic(SECRET), post(SECRET)] {
        assert_refused_everywhere(&server, auth).await?;
    }
    server.register_client(
        CLIENT_ID,
        MockClientAuth::ClientSecretBasic {
            client_secret: SECRET.to_owned(),
        },
        AUDIENCE,
    )?;
    for auth in [
        ClientAuth::None,
        post(SECRET),
        basic("wrong"),
        assertion.clone(),
    ] {
        assert_refused_everywhere(&server, auth).await?;
    }
    server.register_client(
        CLIENT_ID,
        MockClientAuth::ClientSecretPost {
            client_secret: SECRET.to_owned(),
        },
        AUDIENCE,
    )?;
    for auth in [ClientAuth::None, basic(SECRET), post("wrong"), assertion] {
        assert_refused_everywhere(&server, auth).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_public_client_gets_no_machine_token_and_no_introspection() -> TestResult {
    let server = MockOidcServer::start().await?;
    server.register_client(CLIENT_ID, MockClientAuth::None, AUDIENCE)?;
    let client = client(ClientAuth::None)?;
    let outcome = client.post_form(&endpoint(&server, "token")?, GRANT).await;
    assert!(matches!(
        outcome,
        Err(OAuthClientError::Rejected {
            error: OAuthErrorCode::UnauthorizedClient,
            ..
        })
    ));
    let outcome = client
        .post_form(&endpoint(&server, "token/introspect")?, &[("token", "any")])
        .await;
    assert!(matches!(
        outcome,
        Err(OAuthClientError::ClientRefused { .. })
    ));
    Ok(())
}

#[tokio::test]
async fn an_assertion_must_match_issuer_audience_subject_expiry_and_signature() -> TestResult {
    let server = MockOidcServer::start().await?;
    let cluster = Cluster::start(&server).await?;
    let valid = cluster.claims(&server)?;
    let token = cluster.issuer.mint(&valid)?;
    let now = valid.exp.ok_or("expiry")? - 60;
    let untrusted = MockOidcServer::start().await?;
    let denied = [
        (
            "another subject",
            cluster
                .issuer
                .mint(&valid.clone().subject("system:serviceaccount:shop:worker"))?,
        ),
        (
            "another audience",
            cluster.issuer.mint(&valid.clone().audience("kubernetes"))?,
        ),
        (
            "expired",
            cluster.issuer.mint(&valid.clone().expires_at(now - 1))?,
        ),
        (
            "an untrusted issuer",
            untrusted.mint(&valid.clone().issuer(untrusted.issuer()))?,
        ),
        ("another algorithm", hs256_token(b"guess", &valid)?),
        (
            "a changed signature",
            format!("{}AAAA", &token[..token.len() - 4]),
        ),
    ];
    let request = |token: String| {
        let endpoint = endpoint(&server, "token");
        async move {
            let body = serde_html_form::to_string([
                ("grant_type", "client_credentials"),
                (
                    "client_assertion_type",
                    "urn:ietf:params:oauth:client-assertion-type:jwt-bearer",
                ),
                ("client_assertion", token.as_str()),
            ])?;
            let response = baukit_test::test_http_client()
                .build()?
                .post(endpoint?)
                .body(body)
                .send()
                .await?;
            let status = response.status();
            let body: Value = response.json().await?;
            Ok::<_, Box<dyn Error>>((status, body))
        }
    };
    let (status, _) = request(token).await?;
    assert_eq!(status, StatusCode::OK, "the valid assertion");
    for (case, token) in denied {
        let (status, body) = request(token).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{case}");
        assert_eq!(body["error"], "invalid_client", "{case}");
    }
    Ok(())
}

#[tokio::test]
async fn an_assertion_for_another_client_id_is_refused() -> TestResult {
    let server = MockOidcServer::start().await?;
    let cluster = Cluster::start(&server).await?;
    let auth = cluster.assertion(&cluster.claims(&server)?)?;
    server.register_client(
        "other",
        MockClientAuth::ClientAssertion {
            issuer: cluster.issuer.issuer().to_owned(),
            subject: "system:serviceaccount:shop:other".to_owned(),
        },
        AUDIENCE,
    )?;
    let options = EgressOptions::default()
        .with_policy(AddressPolicy::AllowLoopback)
        .with_error_body_limit(4096)?;
    let other = OAuthClient::new(GuardedClient::new("idp", options)?, "other", auth)?;
    let outcome = other.post_form(&endpoint(&server, "token")?, GRANT).await;
    assert!(matches!(
        outcome,
        Err(OAuthClientError::ClientRefused { .. })
    ));
    Ok(())
}

#[tokio::test]
async fn rotation_ends_the_old_secret_at_once_or_after_the_overlap() -> TestResult {
    let server = MockOidcServer::start().await?;
    server.register_client(
        CLIENT_ID,
        MockClientAuth::ClientSecretPost {
            client_secret: "first".to_owned(),
        },
        AUDIENCE,
    )?;
    let accepts = |secret: &'static str| {
        let server = &server;
        async move {
            Ok::<_, Box<dyn Error>>(tokens(server, &client(post(secret))?, GRANT).await.is_ok())
        }
    };
    assert!(accepts("first").await?);

    server.rotate_client_secret(CLIENT_ID, "second")?;
    assert!(!accepts("first").await?);
    assert!(accepts("second").await?);

    server.rotate_client_secret_with_overlap(CLIENT_ID, "third")?;
    assert!(accepts("second").await?);
    assert!(accepts("third").await?);

    server.retire_previous_client_secret(CLIENT_ID)?;
    assert!(!accepts("second").await?);
    assert!(accepts("third").await?);

    assert!(server.rotate_client_secret("unknown", "x").is_err());
    assert!(server.rotate_client_secret(CLIENT_ID, "").is_err());
    Ok(())
}

#[tokio::test]
async fn a_client_recovers_from_a_rotation_whichever_way_the_server_refuses() -> TestResult {
    for answer in [
        MockWrongSecretAnswer::InvalidClient,
        MockWrongSecretAnswer::UnauthorizedClient,
    ] {
        let server = MockOidcServer::start().await?;
        server.set_wrong_secret_answer(answer);
        server.register_client(
            CLIENT_ID,
            MockClientAuth::ClientSecretPost {
                client_secret: "old".to_owned(),
            },
            AUDIENCE,
        )?;
        let directory = TempDir::new()?;
        write_secret(directory.path(), "old")?;
        let client = client(reloadable(directory.path())?)?;
        tokens(&server, &client, GRANT).await?;

        server.rotate_client_secret(CLIENT_ID, "new")?;
        let refused = client.post_form(&endpoint(&server, "token")?, GRANT).await;
        assert!(
            matches!(refused, Err(OAuthClientError::ClientRefused { .. })),
            "{answer:?}: {refused:?}"
        );

        write_secret(directory.path(), "new")?;
        tokens(&server, &client, GRANT).await?;
    }
    Ok(())
}

#[tokio::test]
async fn introspection_reports_expired_foreign_and_revoked_tokens_as_inactive() -> TestResult {
    let server = MockOidcServer::start().await?;
    server.register_client(
        CLIENT_ID,
        MockClientAuth::ClientSecretBasic {
            client_secret: SECRET.to_owned(),
        },
        AUDIENCE,
    )?;
    let client = client(basic(SECRET))?;
    let valid = server.claims("user", AUDIENCE, Duration::from_secs(60))?;
    let expired = server.mint(&valid.clone().expires_at(1))?;
    let foreign = MockOidcServer::start().await?;
    let foreign = foreign.mint(&foreign.claims("user", AUDIENCE, Duration::from_secs(60))?)?;
    let session = server.issue_session("user", AUDIENCE, Duration::from_secs(60))?;
    assert_eq!(
        introspect(&server, &client, &server.mint(&valid)?).await?["active"],
        true
    );
    assert!(server.revoke_session(session.refresh_token()));
    for token in [&expired, &foreign, session.refresh_token(), "garbage"] {
        assert_eq!(
            introspect(&server, &client, token).await?,
            serde_json::json!({"active": false})
        );
    }
    Ok(())
}

#[derive(Debug, Default, serde::Deserialize, serde::Serialize)]
struct Product {
    #[serde(skip_serializing)]
    idp: Option<ClientAuth>,
}

impl baukit_config::Validate for Product {
    fn validate(&self) -> Result<(), baukit_config::ValidationErrors> {
        Ok(())
    }
}

fn reloadable(directory: &Path) -> TestResult<ClientAuth> {
    std::fs::write(
        directory.join("OAUTH_APP__IDP__METHOD"),
        "client_secret_post",
    )?;
    let (config, _): (baukit_config::BaukitConfig<Product>, _) =
        baukit_config::ConfigLoader::new("oauth-app", baukit_config::Environment::Production)?
            .secrets_dir(directory)
            .load_reloadable()?;
    Ok(config.product.idp.ok_or("client authentication")?)
}

fn write_secret(directory: &Path, secret: &str) -> TestResult {
    let next = directory.join("next");
    std::fs::write(&next, secret)?;
    std::fs::rename(next, directory.join("OAUTH_APP__IDP__CLIENT_SECRET"))?;
    Ok(())
}

#[tokio::test]
async fn a_client_session_names_its_client_in_every_access_token() -> TestResult {
    let server = MockOidcServer::start().await?;
    let session =
        server.issue_client_session("alice", AUDIENCE, "agent-1", Duration::from_secs(60))?;
    let refreshed: Value = baukit_test::test_http_client()
        .build()?
        .post(endpoint(&server, "token")?)
        .form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", session.refresh_token()),
        ])
        .send()
        .await?
        .json()
        .await?;
    let refreshed = refreshed["access_token"]
        .as_str()
        .ok_or("no access token")?;
    let own = server.issue_session("alice", AUDIENCE, Duration::from_secs(60))?;

    for token in [session.access_token(), refreshed] {
        let claims = payload(token)?;
        assert_eq!(claims["azp"], "agent-1");
        assert_eq!(claims["client_id"], "agent-1");
        assert_eq!(claims["sub"], "alice");
    }
    assert!(payload(own.access_token())?.get("azp").is_none());
    Ok(())
}
