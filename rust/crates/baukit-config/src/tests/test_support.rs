use std::{
    collections::{BTreeMap, HashMap},
    net::IpAddr,
};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{EnvironmentKeys, EnvironmentKeysError, effective_config};
use crate::{
    ConfigLoader, Environment, LiveSecret, LoadError, Secret, Validate, ValidationError,
    ValidationErrors,
};

const PLANTED: &str = "planted-secret-value";

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
struct Suite {
    identity_claim: String,
    allow_loopback: bool,
}

impl Default for Suite {
    fn default() -> Self {
        Self {
            identity_claim: "library_sub".to_owned(),
            allow_loopback: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Provider {
    First,
    Second,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case", deny_unknown_fields)]
enum Login {
    None {},
    Password {
        username: String,
        secret: LiveSecret,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Upstream {
    address: IpAddr,
    port: u16,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(default)]
struct Product {
    suite: Suite,
    provider: Provider,
    ratio: f64,
    #[serde(rename = "maxItems")]
    max_items: u32,
    tags: Vec<String>,
    peers: BTreeMap<String, Upstream>,
    upstream: Option<Upstream>,
    #[serde(skip_serializing)]
    login: Option<Login>,
    #[serde(skip_serializing)]
    token: Option<Secret<String>>,
    #[serde(skip_serializing)]
    signing_key: LiveSecret,
}

impl Default for Product {
    fn default() -> Self {
        Self {
            suite: Suite {
                identity_claim: "product_sub".to_owned(),
                ..Suite::default()
            },
            provider: Provider::Second,
            ratio: 0.5,
            max_items: 5,
            tags: vec!["a".to_owned(), "b".to_owned()],
            peers: BTreeMap::new(),
            upstream: None,
            login: None,
            token: Some(Secret::new(PLANTED.to_owned())),
            signing_key: LiveSecret::fixed(Secret::new(PLANTED.to_owned())),
        }
    }
}

impl Validate for Product {
    fn validate(&self) -> Result<(), ValidationErrors> {
        match &self.login {
            Some(Login::Password { username, secret }) if username == secret.current().expose() => {
                Err(ValidationErrors::new(vec![ValidationError::new(
                    "login.secret",
                    "must differ from the user name",
                )]))
            }
            _ => Ok(()),
        }
    }
}

fn loader(environment: Environment) -> Result<ConfigLoader, LoadError> {
    Ok(ConfigLoader::new("probe-app", environment)?.environment_collection("tags"))
}

fn product_text() -> String {
    let config = effective_config::<Product>(loader).expect("configuration loads");
    format!("{}\n{}", config.settings, config.changes)
}

fn problems(error: EnvironmentKeysError) -> Vec<String> {
    match error {
        EnvironmentKeysError::Problems(problems) => problems,
        EnvironmentKeysError::Load(error) => panic!("configuration does not load: {error}"),
    }
}

#[test]
fn the_effective_configuration_lists_settings_of_every_environment() {
    let text = product_text();

    for line in [
        "environment = Local",
        "http.port = 8080",
        "product.suite.identity_claim = \"product_sub\"",
        "product.tags[1] = \"b\"",
        "product.upstream = None",
        "- environment = Local",
        "+ environment = Production",
        "- http.hsts_max_age = None",
        "+ http.hsts_max_age = 31536000s",
        "[suite]",
    ] {
        assert!(text.lines().any(|actual| actual == line), "{line}\n{text}");
    }
}

#[test]
fn an_empty_section_that_changes_a_setting_is_shown() {
    let text = product_text();

    let (_, database) = text
        .split_once("## empty [database]\n")
        .expect("an empty database section changes the configuration");
    assert!(
        database.contains("+ database.max_connections = 10"),
        "{text}"
    );
    let (_, upstream) = text.split_once("## empty [upstream]\n").expect("upstream");
    assert!(upstream.contains("fails to load: "), "{text}");
}

#[test]
fn only_the_empty_sections_that_differ_from_local_repeat_for_a_deployment() {
    let text = product_text();

    let (_, production) = text
        .split_once("# production, compared with local\n")
        .expect("production");
    let (_, exceptions) = production
        .split_once("the same as in local, except:\n")
        .expect("a database without a URL is refused outside local");
    assert_eq!(exceptions.matches("## empty [").count(), 1, "{exceptions}");
    assert!(exceptions.contains("## empty [database]\n"), "{exceptions}");
    assert!(
        exceptions.contains("+ refuses to start: database.url: must be set outside local"),
        "{exceptions}"
    );
}

#[test]
fn secret_defaults_are_redacted_by_their_type() {
    let text = product_text();

    assert!(text.contains("product.token = [redacted]"), "{text}");
    assert!(text.contains("product.signing_key = [redacted]"), "{text}");
    assert!(!text.contains(PLANTED), "{text}");
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(default)]
struct Relaxed {
    allow_anything: bool,
}

impl Default for Relaxed {
    fn default() -> Self {
        Self {
            allow_anything: true,
        }
    }
}

impl Validate for Relaxed {
    fn validate(&self) -> Result<(), ValidationErrors> {
        Ok(())
    }
}

#[test]
fn the_effective_configuration_names_why_startup_refuses() {
    let config =
        effective_config::<Relaxed>(|environment| ConfigLoader::new("relaxed", environment))
            .expect("configuration loads");

    assert!(!config.settings.contains("refuses to start"), "{config:?}");
    assert_eq!(
        config
            .changes
            .matches("+ refuses to start: product.allow_anything: must not be true")
            .count(),
        2,
        "{config:?}"
    );
}

#[test]
fn every_setting_of_the_type_is_checked() {
    let error = EnvironmentKeys::new(loader(Environment::Local).expect("loader"))
        .exempt("peers", "")
        .check::<Product>()
        .expect_err("the map itself is not a setting");
    assert_eq!(problems(error), ["peers: no such setting"]);

    let loaded = EnvironmentKeys::new(loader(Environment::Local).expect("loader"))
        .check::<Product>()
        .expect("every setting loads");

    for path in [
        "database.credentials.key",
        "database.listen_url",
        "http.bind_address",
        "http.cors_allowed_origins",
        "rate_limit.ip.burst",
        "login.method",
        "login.secret",
        "maxItems",
        "peers.probe.address",
        "provider",
        "signing_key",
        "suite.allow_loopback",
        "tags",
        "token",
        "upstream.port",
    ] {
        assert!(
            loaded.iter().any(|known| known == path),
            "{path}: {loaded:?}"
        );
    }
    assert!(!loaded.iter().any(|path| path == "environment"));
}

#[test]
fn a_list_without_a_registered_collection_fails() {
    let loader = ConfigLoader::new("probe-app", Environment::Local).expect("loader");
    let error = EnvironmentKeys::new(loader)
        .check::<Product>()
        .expect_err("`tags` is not registered");

    let problems = problems(error);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].starts_with("tags: ") && problems[0].contains("environment_collection"),
        "{problems:?}"
    );
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct Unreachable {
    #[serde(rename = "apiToken", skip_serializing)]
    api_token: Option<Secret<String>>,
}

#[test]
fn a_renamed_secret_fails_until_it_is_exempt_with_a_reason() {
    let keys = || EnvironmentKeys::new(loader(Environment::Local).expect("loader"));

    let found = problems(keys().check::<Unreachable>().expect_err("cannot be set"));
    assert_eq!(found, ["apiToken: PROBE_APP__APITOKEN does not reach it"]);
    let found = problems(
        keys()
            .exempt("apiToken", " ")
            .check::<Unreachable>()
            .expect_err("blank reason"),
    );
    assert_eq!(found, ["apiToken: the exemption has no reason"]);
    keys()
        .exempt("apiToken", "only the local file sets it")
        .check::<Unreachable>()
        .expect("exempt");
    let found = problems(
        keys()
            .exempt("apiToken", "only the local file sets it")
            .exempt("http.port", "not needed")
            .check::<Unreachable>()
            .expect_err("`http.port` loads"),
    );
    assert_eq!(found, ["http.port: loads, so drop its exemption"]);
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct Coded {
    code: Option<Code>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
#[derive(Clone)]
struct Code(String);

impl From<Code> for String {
    fn from(code: Code) -> Self {
        code.0
    }
}

impl TryFrom<String> for Code {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.starts_with("code:") {
            Ok(Self(value))
        } else {
            Err("must start with `code:`")
        }
    }
}

#[test]
fn a_type_with_its_own_syntax_needs_a_sample() {
    let keys = || EnvironmentKeys::new(loader(Environment::Local).expect("loader"));

    let found = problems(keys().check::<Coded>().expect_err("no sample fits"));
    assert!(found[0].contains("give one with `sample`"), "{found:?}");
    let loaded = keys()
        .sample("code", json!("code:1"))
        .check::<Coded>()
        .expect("the sample loads");
    assert!(loaded.iter().any(|path| path == "code"));
}

#[test]
fn a_reason_for_an_allow_setting_that_is_gone_fails() {
    let loader = loader(Environment::Local)
        .expect("loader")
        .allow_outside_local("suite.allow_everything", "renamed long ago");
    let found = problems(
        EnvironmentKeys::new(loader)
            .check::<Product>()
            .expect_err("stale"),
    );
    assert_eq!(found, ["suite.allow_everything: no such setting"]);
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(default)]
struct Limits {
    per_region: HashMap<String, u32>,
    retries: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            per_region: (0..16)
                .map(|index| (format!("region{index}"), index))
                .collect(),
            retries: 3,
        }
    }
}

impl Validate for Limits {
    fn validate(&self) -> Result<(), ValidationErrors> {
        Ok(())
    }
}

#[test]
fn settings_in_a_hash_map_load_whatever_the_order_of_its_entries() {
    let loader = ConfigLoader::new("probe-app", Environment::Local).expect("loader builds");

    let loaded = EnvironmentKeys::new(loader)
        .check::<Limits>()
        .expect("every setting loads");

    assert!(
        loaded.contains(&"per_region.region7".to_owned()),
        "{loaded:?}"
    );
    assert!(loaded.contains(&"retries".to_owned()), "{loaded:?}");
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct Directory {
    upstreams: Vec<Region>,
}

#[derive(Debug, Deserialize, Serialize)]
struct Region {
    name: String,
    address: IpAddr,
    port: u16,
    weights: BTreeMap<String, u32>,
}

#[test]
fn a_list_of_objects_loads_whatever_the_order_of_their_keys() {
    let loader = ConfigLoader::new("probe-app", Environment::Local)
        .expect("loader builds")
        .environment_collection("upstreams");
    let weights: BTreeMap<String, u32> = (0..16)
        .map(|index| (format!("zone{index}"), index))
        .collect();
    let region = json!({"name": "a", "address": "127.0.0.1", "port": 1, "weights": weights});

    let loaded = EnvironmentKeys::new(loader)
        .sample("upstreams", json!([region]))
        .check::<Directory>()
        .expect("the list loads");

    assert!(loaded.contains(&"upstreams".to_owned()), "{loaded:?}");
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(untagged)]
enum Amount {
    Count(u32),
    Label(String),
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(default)]
struct Budget {
    amount: Amount,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            amount: Amount::Count(5),
        }
    }
}

#[test]
fn a_setting_that_reads_text_and_numbers_differently_fails() {
    let loader = ConfigLoader::new("probe-app", Environment::Local).expect("loader builds");

    let found = problems(
        EnvironmentKeys::new(loader)
            .sample("amount", json!(7))
            .check::<Budget>()
            .expect_err("the variable gives a label and the file a count"),
    );

    assert_eq!(
        found,
        ["amount: reads a different value from its variable than from a file"]
    );
}
