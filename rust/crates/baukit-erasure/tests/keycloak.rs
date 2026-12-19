#![cfg(test)]
#![cfg(feature = "keycloak")]
use baukit_auth::client_auth::ClientAuth;
use baukit_config::{LiveSecret, Secret};
use baukit_erasure::{
    IdentityAccountDeleter, IdentityDeletionError, KeycloakAccountDeleter, KeycloakDeletionConfig,
};
use baukit_test::{
    KeycloakTestContainer, SHARED_KEYCLOAK_ADMIN_PASSWORD_VAR, SHARED_KEYCLOAK_ADMIN_USERNAME_VAR,
    SHARED_KEYCLOAK_URL_VAR, StartContainer as _,
};
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use std::{error::Error, path::PathBuf, process::Command, time::Duration};
use testcontainers::{
    ContainerAsync, GenericBuildableImage, GenericImage, ImageExt,
    core::{IntoContainerPort, WaitFor},
    runners::AsyncBuilder,
};

// Same bound as baukit-test's KeycloakTestContainer: a cold Keycloak start takes over the 60 s default when nextest
// starts other containers beside it.
const KEYCLOAK_STARTUP_TIMEOUT: Duration = Duration::from_secs(180);
const DEFAULT_SHARED_ADMIN_USERNAME: &str = "admin";
const DEFAULT_SHARED_ADMIN_PASSWORD: &str = "baukit-test-admin";

struct KeycloakAdmin {
    base: String,
    username: String,
    password: String,
    _container: Option<ContainerAsync<GenericImage>>,
}

impl KeycloakAdmin {
    async fn connect_or_start() -> Result<Self, Box<dyn Error>> {
        if let Some(base) = non_empty_var(SHARED_KEYCLOAK_URL_VAR) {
            let username = non_empty_var(SHARED_KEYCLOAK_ADMIN_USERNAME_VAR)
                .unwrap_or_else(|| DEFAULT_SHARED_ADMIN_USERNAME.to_owned());
            let password = non_empty_var(SHARED_KEYCLOAK_ADMIN_PASSWORD_VAR)
                .unwrap_or_else(|| DEFAULT_SHARED_ADMIN_PASSWORD.to_owned());
            return Ok(Self {
                base: base.trim_end_matches('/').to_owned(),
                username,
                password,
                _container: None,
            });
        }
        let image = GenericBuildableImage::new("baukit-erasure-keycloak-test", "26.8.2")
            .with_dockerfile_string("FROM quay.io/keycloak/keycloak:26.8.2@sha256:c68e286cacd87b942ac1939a0a1481461109d6acd3a57dc496969a319a76bbf0\nENV JAVA_OPTS_KC_HEAP=\"-Xms128m -Xmx512m\"\nRUN /opt/keycloak/bin/kc.sh build\n")
            .build_image().await?;
        let container = image
            .with_exposed_port(8080.tcp())
            .with_wait_for(WaitFor::message_on_stdout("Listening on:"))
            .with_env_var("KC_BOOTSTRAP_ADMIN_USERNAME", "admin")
            .with_env_var("KC_BOOTSTRAP_ADMIN_PASSWORD", "test-admin-password")
            .with_cmd([
                "start",
                "--optimized",
                "--http-enabled=true",
                "--hostname-strict=false",
            ])
            .with_labels(baukit_test::container_labels())
            .with_startup_timeout(KEYCLOAK_STARTUP_TIMEOUT)
            .start_container()
            .await?;
        let base = format!(
            "http://{}:{}",
            container.get_host().await?,
            container.get_host_port_ipv4(8080).await?
        );
        Ok(Self {
            base,
            username: "admin".to_owned(),
            password: "test-admin-password".to_owned(),
            _container: Some(container),
        })
    }

    async fn token(&self, client: &Client) -> Result<String, Box<dyn Error>> {
        let token: Value = client
            .post(format!(
                "{}/realms/master/protocol/openid-connect/token",
                self.base
            ))
            .form(&[
                ("grant_type", "password"),
                ("client_id", "admin-cli"),
                ("username", self.username.as_str()),
                ("password", self.password.as_str()),
            ])
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(token["access_token"]
            .as_str()
            .ok_or("missing admin token")?
            .into())
    }

    async fn delete_realm_best_effort(&self, client: &Client, realm: &str) {
        if let Ok(token) = self.token(client).await {
            let _ = client
                .delete(format!("{}/admin/realms/{realm}", self.base))
                .bearer_auth(&token)
                .send()
                .await;
        }
    }
}

fn non_empty_var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

async fn reconcile_generated_realm(
    client: &Client,
    admin: &KeycloakAdmin,
) -> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    let root = generate_fixture(directory.path())?;
    admin
        .delete_realm_best_effort(client, "reconcile-fixture")
        .await;
    let outcome = reconcile_generated_realm_inner(client, admin, &root).await;
    admin
        .delete_realm_best_effort(client, "reconcile-fixture")
        .await;
    outcome
}

async fn reconcile_generated_realm_inner(
    client: &Client,
    admin: &KeycloakAdmin,
    root: &std::path::Path,
) -> Result<(), Box<dyn Error>> {
    let base = &admin.base;
    let token = &admin.token(client).await?;
    let realm: Value = serde_json::from_slice(&std::fs::read(root.join("keycloak/realm.json"))?)?;
    client
        .post(format!("{base}/admin/realms"))
        .bearer_auth(token)
        .json(&realm)
        .send()
        .await?
        .error_for_status()?;
    delete_backend_client(client, base, token).await?;
    for _ in 0..2 {
        run_reconcile(admin, root)?;
    }
    let token_response = client
        .post(format!(
            "{base}/realms/reconcile-fixture/protocol/openid-connect/token"
        ))
        .form(&[
            ("grant_type", "client_credentials"),
            ("client_id", "reconcile-fixture-backend"),
            ("client_secret", backend_client_secret(&realm)?),
        ])
        .send()
        .await?
        .error_for_status()?;
    let access: Value = token_response.json().await?;
    assert!(access["access_token"].as_str().is_some());
    check_sso_and_refresh(base, root).await?;
    Ok(())
}

fn generate_fixture(directory: &std::path::Path) -> Result<PathBuf, Box<dyn Error>> {
    let repository = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()?;
    let generated = Command::new("cargo")
        .args([
            "run",
            "--manifest-path",
            repository
                .join("cli/Cargo.toml")
                .to_str()
                .ok_or("CLI path")?,
            "--bin",
            "baukit",
            "--",
            "new",
            "reconcile-fixture",
            "--backend",
            "--web",
            "--auth",
            "oidc",
            "--dir",
            directory.to_str().ok_or("fixture path")?,
            "--baukit-path",
            repository.join("rust").to_str().ok_or("Rust path")?,
        ])
        .env("CARGO_BUILD_JOBS", "6")
        .output()?;
    assert!(
        generated.status.success(),
        "{}",
        String::from_utf8_lossy(&generated.stderr)
    );
    Ok(directory.join("reconcile-fixture"))
}

async fn delete_backend_client(
    client: &Client,
    base: &str,
    token: &str,
) -> Result<(), Box<dyn Error>> {
    let clients: Vec<Value> = client
        .get(format!(
            "{base}/admin/realms/reconcile-fixture/clients?clientId=reconcile-fixture-backend"
        ))
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let identity = clients[0]["id"].as_str().ok_or("backend client id")?;
    client
        .delete(format!(
            "{base}/admin/realms/reconcile-fixture/clients/{identity}"
        ))
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?;
    Ok(())
}

fn run_reconcile(admin: &KeycloakAdmin, root: &std::path::Path) -> Result<(), Box<dyn Error>> {
    let reconciled = Command::new("python3")
        .args([
            "scripts/reconcile_keycloak.py",
            "--keycloak-url",
            &admin.base,
        ])
        .current_dir(root)
        .env("KC_BOOTSTRAP_ADMIN_PASSWORD", &admin.password)
        .output()?;
    assert!(
        reconciled.status.success(),
        "{}{}",
        String::from_utf8_lossy(&reconciled.stdout),
        String::from_utf8_lossy(&reconciled.stderr)
    );
    Ok(())
}

fn backend_client_secret(realm: &Value) -> Result<&str, Box<dyn Error>> {
    Ok(realm["clients"]
        .as_array()
        .ok_or("clients")?
        .iter()
        .find(|value| value["clientId"] == "reconcile-fixture-backend")
        .ok_or("backend client")?["secret"]
        .as_str()
        .ok_or("creation secret")?)
}

async fn check_sso_and_refresh(base: &str, root: &std::path::Path) -> Result<(), Box<dyn Error>> {
    let issuer = format!("{base}/realms/reconcile-fixture");
    let tokens = tempfile::NamedTempFile::new()?;
    let login = Command::new("python3")
        .args(["-c", include_str!("support/keycloak_login.py")])
        .arg(root)
        .arg(&issuer)
        .arg(tokens.path())
        .output()?;
    if !login.status.success() {
        return Err("Keycloak authorization-code login failed".into());
    }
    let responses: Value = serde_json::from_slice(&std::fs::read(tokens.path())?)?;
    let verifier = baukit_auth::OidcVerifier::discover(baukit_auth::OidcConfig::new(
        &issuer,
        "reconcile-fixture-backend",
    )?)
    .await?;
    let principal = verifier
        .verify(
            responses["initial"]["access_token"]
                .as_str()
                .ok_or("initial access token")?,
        )
        .await?;
    let authenticated_at = principal
        .authenticated_at()
        .ok_or("missing verified auth_time")?;
    for name in ["refreshed", "silent"] {
        let subsequent = verifier
            .verify(
                responses[name]["access_token"]
                    .as_str()
                    .ok_or("subsequent access token")?,
            )
            .await?;
        assert_eq!(subsequent.subject(), principal.subject(), "{name}");
        assert_eq!(
            subsequent.authenticated_at(),
            Some(authenticated_at),
            "{name} must preserve the first login time"
        );
    }
    let forced = verifier
        .verify(
            responses["forced"]["access_token"]
                .as_str()
                .ok_or("forced-login access token")?,
        )
        .await?;
    assert_eq!(forced.subject(), principal.subject());
    assert!(
        forced
            .authenticated_at()
            .ok_or("missing forced-login auth_time")?
            > authenticated_at,
        "prompt=login must authenticate in a later second"
    );
    Ok(())
}

fn erasure_realm_json() -> Value {
    json!({
        "realm": "erasure",
        "enabled": true,
        "clients": [
            {
                "clientId": "backend",
                "secret": "test-secret",
                "publicClient": false,
                "serviceAccountsEnabled": true,
                "defaultClientScopes": ["web-origins", "acr", "profile", "roles", "basic", "email", "kc-admin-api"]
            },
            {
                "clientId": "unprivileged",
                "secret": "test-secret",
                "publicClient": false,
                "serviceAccountsEnabled": true,
                "defaultClientScopes": ["web-origins", "acr", "profile", "roles", "basic", "email", "kc-admin-api"]
            }
        ],
        "users": [{
            "username": "service-account-backend",
            "serviceAccountClientId": "backend",
            "enabled": true,
            "clientRoles": {"realm-management": ["manage-users"]}
        }]
    })
}

#[tokio::test]
#[ignore = "requires Docker Keycloak"]
async fn deletes_user_treats_404_as_success_and_requires_manage_users() -> Result<(), Box<dyn Error>>
{
    let admin = KeycloakAdmin::connect_or_start().await?;
    let client = baukit_test::test_http_client().no_proxy().build()?;
    reconcile_generated_realm(&client, &admin).await?;
    let (erasure_realm, _shared_fixture) = if admin._container.is_none() {
        let fixture =
            KeycloakTestContainer::start("erasure", serde_json::to_vec(&erasure_realm_json())?)
                .await?;
        (fixture.realm().to_owned(), Some(fixture))
    } else {
        // Master realm admin tokens live 60 s; the reconcile above can outlast one on a loaded host.
        let token = admin.token(&client).await?;
        client
            .post(format!("{}/admin/realms", admin.base))
            .bearer_auth(&token)
            .json(&erasure_realm_json())
            .send()
            .await?
            .error_for_status()?;
        ("erasure".to_owned(), None)
    };
    let token = admin.token(&client).await?;
    let subject = create_user(&client, &admin.base, &erasure_realm, &token).await?;
    let config = KeycloakDeletionConfig {
        base_url: admin.base.clone(),
        realm: erasure_realm.clone(),
        client_id: "unprivileged".into(),
        client_auth: ClientAuth::ClientSecretPost {
            client_secret: LiveSecret::fixed(Secret::new("test-secret".into())),
        },
        allow_local_http: true,
    };
    assert_eq!(
        KeycloakAccountDeleter::new(config.clone())?
            .delete_account(&subject)
            .await,
        Err(IdentityDeletionError::Permanent)
    );
    assert_eq!(
        user_status(&client, &admin.base, &erasure_realm, &token, &subject).await?,
        StatusCode::OK
    );
    let adapter = KeycloakAccountDeleter::new(KeycloakDeletionConfig {
        client_id: "backend".into(),
        ..config
    })?;
    adapter.delete_account(&subject).await?;
    assert_eq!(
        user_status(&client, &admin.base, &erasure_realm, &token, &subject).await?,
        StatusCode::NOT_FOUND
    );
    adapter.delete_account(&subject).await?;
    Ok(())
}

async fn create_user(
    client: &Client,
    base: &str,
    realm: &str,
    token: &str,
) -> Result<String, Box<dyn Error>> {
    let response = client
        .post(format!("{base}/admin/realms/{realm}/users"))
        .bearer_auth(token)
        .json(&json!({"username":"erase-me", "enabled":true}))
        .send()
        .await?
        .error_for_status()?;
    Ok(response
        .headers()
        .get("location")
        .ok_or("missing user location")?
        .to_str()?
        .rsplit('/')
        .next()
        .ok_or("missing user id")?
        .to_owned())
}

async fn user_status(
    client: &Client,
    base: &str,
    realm: &str,
    token: &str,
    subject: &str,
) -> Result<StatusCode, Box<dyn Error>> {
    Ok(client
        .get(format!("{base}/admin/realms/{realm}/users/{subject}"))
        .bearer_auth(token)
        .send()
        .await?
        .status())
}
