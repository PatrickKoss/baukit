use std::{collections::BTreeMap, fs};

use serde::{Deserialize, Serialize};

use super::{TestDirectory, run_env_helper};
use crate::{BaukitConfig, ConfigLoader, Environment, Secret, Validate, ValidationErrors};

const VALUE: &str = "value-that-must-not-show";
const HELPER: &str = "BAUKIT_CONFIG_ENV_HELPER";

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct Product {
    auth: Auth,
    #[serde(skip_serializing)]
    profiles: BTreeMap<String, Profile>,
    worker: Option<Worker>,
    client: Client,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct Auth {
    browser_session: BrowserSession,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct BrowserSession {
    enabled: bool,
    #[serde(skip_serializing)]
    client_auth: ClientAuth,
}

#[derive(Debug, Default, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case", deny_unknown_fields)]
enum ClientAuth {
    #[default]
    None,
    ClientSecret {
        secret: Secret<String>,
    },
}

#[derive(Debug, Deserialize)]
struct Profile {
    api_key: Secret<String>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct Worker {
    concurrency: u16,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct Client {
    #[serde(rename = "regionId")]
    region: String,
}

impl Validate for Product {
    fn validate(&self) -> Result<(), ValidationErrors> {
        Ok(())
    }
}

fn loader() -> ConfigLoader {
    ConfigLoader::new("unknown-app", Environment::Staging)
        .expect("loader")
        .without_local_file()
}

fn load(
    files: &[(&str, &str)],
    configure: impl Fn(ConfigLoader) -> ConfigLoader,
) -> BaukitConfig<Product> {
    let directory = TestDirectory::new();
    for (name, value) in files {
        fs::write(directory.path().join(name), value).expect("write secret file");
    }
    configure(loader().secrets_dir(directory.path()))
        .load()
        .expect("unknown keys do not stop the process")
}

fn in_helper() -> bool {
    std::env::var_os(HELPER).is_some()
}

#[test]
fn a_secret_file_of_a_removed_field_is_named_and_the_process_starts() {
    let config = load(
        &[
            ("UNKNOWN_APP__AUTH__BROWSER_SESSION__CLIENT_SECRET", VALUE),
            ("UNKNOWN_APP__AUTH__BROWSER_SESSION__ENABLED", "true"),
            ("OTHER_APP__AUTH__NONE", VALUE),
        ],
        |loader| loader,
    );

    assert!(config.product.auth.browser_session.enabled);
    assert_eq!(
        config.unknown_keys.names(),
        ["UNKNOWN_APP__AUTH__BROWSER_SESSION__CLIENT_SECRET"]
    );
    let error = config.unknown_keys.reject().expect_err("rejected");
    for text in [
        format!("{config:?}"),
        format!("{error:?}"),
        error.to_string(),
    ] {
        assert!(text.contains("BROWSER_SESSION__CLIENT_SECRET"), "{text}");
        assert!(!text.contains(VALUE), "{text}");
    }
}

#[test]
fn variables_that_set_nothing_are_named() {
    let names = [
        "UNKNOWN_APP__HTTP__PROT",
        "UNKNOWN_APP__RATE_LIMIT__IP__ENABLD",
        "UNKNOWN_APP__WORKERS__CONCURRENCY",
        "UNKNOWN_APP__WORKER__PARALLELISM",
        "UNKNOWN_APP__ENVIRONMENT",
    ];
    let mut variables = names.map(|name| (name, "1")).to_vec();
    variables.push(("UNKNOWN_APP__WORKER__CONCURRENCY", "3"));
    run_env_helper("unknown_keys::variables_helper", &variables);
}

#[test]
fn variables_helper() {
    if !in_helper() {
        return;
    }
    let config = loader().load::<Product>().expect("starts");
    assert_eq!(config.product.worker.expect("worker").concurrency, 3);
    assert_eq!(
        config.unknown_keys.names(),
        [
            "UNKNOWN_APP__ENVIRONMENT",
            "UNKNOWN_APP__HTTP__PROT",
            "UNKNOWN_APP__RATE_LIMIT__IP__ENABLD",
            "UNKNOWN_APP__WORKERS__CONCURRENCY",
            "UNKNOWN_APP__WORKER__PARALLELISM",
        ]
    );
}

#[test]
fn every_kind_of_field_that_is_read_counts_as_known() {
    let config = load(
        &[
            ("UNKNOWN_APP__DATABASE__URL", "postgres://db.internal/app"),
            ("UNKNOWN_APP__DATABASE__CREDENTIALS__METHOD", "password"),
            ("UNKNOWN_APP__DATABASE__CREDENTIALS__USERNAME", "app"),
            ("UNKNOWN_APP__DATABASE__CREDENTIALS__PASSWORD", VALUE),
            (
                "UNKNOWN_APP__HTTP__CORS_ALLOWED_ORIGINS",
                "[\"https://app.example\"]",
            ),
            (
                "UNKNOWN_APP__AUTH__BROWSER_SESSION__CLIENT_AUTH__METHOD",
                "client_secret",
            ),
            (
                "UNKNOWN_APP__AUTH__BROWSER_SESSION__CLIENT_AUTH__SECRET",
                VALUE,
            ),
            ("UNKNOWN_APP__PROFILES__AZURE__API_KEY", VALUE),
            ("UNKNOWN_APP__CLIENT__REGIONID", "eu"),
        ],
        |loader| loader,
    );

    assert_eq!(config.product.client.region, "eu");
    let client_auth = &config.product.auth.browser_session.client_auth;
    assert!(matches!(client_auth, ClientAuth::ClientSecret { secret } if secret.expose() == VALUE));
    assert_eq!(config.product.profiles["azure"].api_key.expose(), VALUE);
    assert!(config.unknown_keys.is_empty(), "{}", config.unknown_keys);
    config.unknown_keys.reject().expect("nothing to reject");
}

#[test]
fn a_declared_key_counts_as_known_only_with_a_reason() {
    let files = [
        ("UNKNOWN_APP__CONTENT__BASE_URL", VALUE),
        ("UNKNOWN_APP__CONTENTS", VALUE),
        ("UNKNOWN_APP__SEED_ON_START", VALUE),
    ];
    let config = load(&files, |loader| {
        loader
            .read_elsewhere("content", "the importer reads its section itself")
            .read_elsewhere("seed_on_start", " ")
    });

    assert_eq!(
        config.unknown_keys.names(),
        ["UNKNOWN_APP__CONTENTS", "UNKNOWN_APP__SEED_ON_START"]
    );
}

#[test]
fn a_service_without_product_settings_starts_with_an_unknown_key() {
    let directory = TestDirectory::new();
    fs::write(directory.path().join("UNKNOWN_APP__OLD__SETTING"), VALUE).expect("write");
    let config = loader()
        .secrets_dir(directory.path())
        .load::<()>()
        .expect("starts");
    assert_eq!(config.unknown_keys.names(), ["UNKNOWN_APP__OLD__SETTING"]);
}
