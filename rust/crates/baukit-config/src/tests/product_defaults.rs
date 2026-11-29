use serde::{Deserialize, Deserializer, Serialize};

use super::{TestDirectory, run_env_helper};
use crate::{ConfigLoader, Environment, Secret, Validate, ValidationErrors};

#[derive(Debug, Deserialize, Serialize)]
#[serde(default)]
struct Section {
    claim: String,
    loopback: bool,
    #[serde(deserialize_with = "empty_as_none")]
    domain: Option<String>,
}

impl Default for Section {
    fn default() -> Self {
        Self {
            claim: "section_sub".into(),
            loopback: false,
            domain: None,
        }
    }
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct StandardShadow {
    port: u16,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(default)]
struct Product {
    section: Section,
    #[serde(rename = "maxItems")]
    max_items: u32,
    tags: Vec<String>,
    #[serde(skip_serializing)]
    token: Option<Secret<String>>,
    http: StandardShadow,
}

impl Default for Product {
    fn default() -> Self {
        Self {
            section: Section {
                claim: "sub".into(),
                ..Section::default()
            },
            max_items: 5,
            tags: vec!["a".into(), "b".into()],
            token: None,
            http: StandardShadow { port: 1 },
        }
    }
}

impl Validate for Product {
    fn validate(&self) -> Result<(), ValidationErrors> {
        Ok(())
    }
}

fn empty_as_none<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.filter(|value| !value.is_empty()))
}

fn loader(app: &str) -> ConfigLoader {
    ConfigLoader::new(app, Environment::Local)
        .expect("valid loader")
        .without_local_file()
        .without_dotenv()
}

#[test]
fn product_defaults_apply_without_any_source() {
    let config = loader("product_defaults_plain")
        .load::<Product>()
        .expect("defaults load");

    assert_eq!(config.product.section.claim, "sub");
    assert_eq!(config.product.section.domain, None);
    assert_eq!(config.product.max_items, 5);
    assert!(config.product.token.is_none());
}

#[test]
fn standard_keys_in_product_defaults_do_not_shadow_standard_config() {
    let config = loader("product_defaults_shadow")
        .load::<Product>()
        .expect("defaults load");

    assert_eq!(config.http.port, 8080);
}

#[test]
fn environment_sibling_keeps_nested_product_default() {
    run_env_helper(
        "product_defaults::environment_sibling_helper",
        &[
            ("PRODUCT_DEFAULTS_ENV__SECTION__LOOPBACK", "true"),
            ("PRODUCT_DEFAULTS_ENV__TOKEN", "0123"),
        ],
    );
}

#[test]
fn environment_sibling_helper() {
    if std::env::var_os("BAUKIT_CONFIG_ENV_HELPER").is_none() {
        return;
    }

    let config = loader("product-defaults-env")
        .load::<Product>()
        .expect("env config");

    assert!(config.product.section.loopback);
    assert_eq!(config.product.section.claim, "sub");
    assert_eq!(
        config
            .product
            .token
            .as_ref()
            .map(Secret::expose)
            .map(String::as_str),
        Some("0123")
    );
}

#[test]
fn local_file_beats_product_default() {
    let directory = TestDirectory::new();
    let file = directory.path().join("local.toml");
    std::fs::write(
        &file,
        "maxItems = 9\ntags = [\"c\"]\n\n[section]\nclaim = \"file_sub\"\ndomain = \"\"\n",
    )
    .expect("write local config");

    let config = ConfigLoader::new("product_defaults_file", Environment::Local)
        .expect("valid loader")
        .local_file(file)
        .without_dotenv()
        .load::<Product>()
        .expect("file config");

    assert_eq!(config.product.section.claim, "file_sub");
    assert_eq!(config.product.section.domain, None);
    assert_eq!(config.product.max_items, 9);
    assert_eq!(config.product.tags, vec!["c".to_owned()]);
}

#[test]
fn unserializable_defaults_are_a_load_error() {
    #[derive(Debug, Default, Deserialize)]
    struct Broken;

    impl Serialize for Broken {
        fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
            Err(serde::ser::Error::custom("no defaults"))
        }
    }

    impl Validate for Broken {
        fn validate(&self) -> Result<(), ValidationErrors> {
            Ok(())
        }
    }

    let error = loader("product_defaults_broken")
        .load::<Broken>()
        .expect_err("serialization failure");

    assert!(
        matches!(error, crate::LoadError::ProductDefaults(_)),
        "{error}"
    );
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(default)]
struct LimitedProduct {
    invitations: crate::RateLimitScopeConfig,
    fail_mode: crate::RateLimitFailMode,
}

impl Default for LimitedProduct {
    fn default() -> Self {
        Self {
            invitations: crate::RateLimitScopeConfig {
                enabled: true,
                requests_per_period: 3,
                period: std::time::Duration::from_secs(3600),
                burst: 1,
            },
            fail_mode: crate::RateLimitFailMode::Closed,
        }
    }
}

impl Validate for LimitedProduct {
    fn validate(&self) -> Result<(), ValidationErrors> {
        Ok(())
    }
}

#[test]
fn rate_limit_sections_keep_product_defaults_under_a_partial_override() {
    run_env_helper(
        "product_defaults::rate_limit_sections_helper",
        &[("PRODUCT_DEFAULTS_LIMIT__INVITATIONS__BURST", "4")],
    );
}

#[test]
fn rate_limit_sections_helper() {
    if std::env::var_os("BAUKIT_CONFIG_ENV_HELPER").is_none() {
        return;
    }

    let config = loader("product-defaults-limit")
        .load::<LimitedProduct>()
        .expect("env config");

    let invitations = &config.product.invitations;
    assert_eq!(invitations.burst, 4);
    assert_eq!(invitations.requests_per_period, 3);
    assert_eq!(invitations.period, std::time::Duration::from_secs(3600));
    assert_eq!(config.product.fail_mode, crate::RateLimitFailMode::Closed);
}

#[test]
fn a_sub_second_period_default_is_a_load_error_not_a_zero() {
    #[derive(Debug, Deserialize, Serialize)]
    #[serde(default)]
    struct HalfSecond {
        limit: crate::RateLimitScopeConfig,
    }

    impl Default for HalfSecond {
        fn default() -> Self {
            Self {
                limit: crate::RateLimitScopeConfig {
                    period: std::time::Duration::from_millis(500),
                    ..crate::RateLimitScopeConfig::default()
                },
            }
        }
    }

    impl Validate for HalfSecond {
        fn validate(&self) -> Result<(), ValidationErrors> {
            Ok(())
        }
    }

    let error = loader("product_defaults_half_second")
        .load::<HalfSecond>()
        .expect_err("a period the field cannot read back");

    assert!(
        matches!(error, crate::LoadError::ProductDefaults(_)),
        "{error}"
    );
    assert!(error.to_string().contains("whole seconds"), "{error}");
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct SharedFields {
    claim: String,
    loopback: bool,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(default)]
struct RepeatsFlattenedField {
    claim: String,
    #[serde(flatten)]
    shared: SharedFields,
}

impl Default for RepeatsFlattenedField {
    fn default() -> Self {
        Self {
            claim: "product_sub".into(),
            shared: SharedFields::default(),
        }
    }
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct NestedDuplicate {
    auth: RepeatsFlattenedField,
}

impl Validate for NestedDuplicate {
    fn validate(&self) -> Result<(), ValidationErrors> {
        Ok(())
    }
}

#[test]
fn a_flattened_section_repeating_a_field_is_a_load_error_naming_the_key() {
    let error = loader("product_defaults_duplicate")
        .load::<NestedDuplicate>()
        .expect_err("duplicate key");

    assert!(
        matches!(error, crate::LoadError::ProductDefaults(_)),
        "{error}"
    );
    assert!(
        error
            .to_string()
            .contains("`auth.claim` is serialized twice"),
        "{error}"
    );
}

#[test]
fn equal_keys_in_sibling_sections_are_not_duplicates() {
    #[derive(Debug, Default, Deserialize, Serialize)]
    #[serde(default)]
    struct Siblings {
        first: SharedFields,
        second: SharedFields,
        list: Vec<SharedFields>,
    }

    impl Validate for Siblings {
        fn validate(&self) -> Result<(), ValidationErrors> {
            Ok(())
        }
    }

    let config = loader("product_defaults_siblings")
        .load::<Siblings>()
        .expect("sibling sections load");

    assert!(config.product.list.is_empty());
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(default)]
struct CamelSection {
    #[serde(rename = "regionId")]
    region_id: String,
    #[serde(rename = "baseUrl")]
    base_url: Option<String>,
}

impl Default for CamelSection {
    fn default() -> Self {
        Self {
            region_id: "default-region".into(),
            base_url: None,
        }
    }
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct CamelProduct {
    #[serde(rename = "remoteApi")]
    remote_api: CamelSection,
    #[serde(rename = "maxItems")]
    max_items: u32,
}

impl Validate for CamelProduct {
    fn validate(&self) -> Result<(), ValidationErrors> {
        Ok(())
    }
}

#[test]
fn environment_sets_mixed_case_keys_known_from_the_defaults() {
    run_env_helper(
        "product_defaults::mixed_case_environment_helper",
        &[
            ("PRODUCT_DEFAULTS_CAMEL__REMOTEAPI__REGIONID", "env-region"),
            (
                "PRODUCT_DEFAULTS_CAMEL__REMOTEAPI__BASEURL",
                "https://env.test",
            ),
            ("PRODUCT_DEFAULTS_CAMEL__MAXITEMS", "7"),
        ],
    );
}

#[test]
fn mixed_case_environment_helper() {
    if std::env::var_os("BAUKIT_CONFIG_ENV_HELPER").is_none() {
        return;
    }

    let config = loader("product-defaults-camel")
        .load::<CamelProduct>()
        .expect("env config");

    assert_eq!(config.product.remote_api.region_id, "env-region");
    assert_eq!(
        config.product.remote_api.base_url.as_deref(),
        Some("https://env.test")
    );
    assert_eq!(config.product.max_items, 7);
}

#[test]
fn keys_that_differ_only_by_case_are_a_load_error() {
    #[derive(Debug, Default, Deserialize, Serialize)]
    #[serde(default)]
    struct Ambiguous {
        #[serde(rename = "regionId")]
        region_id: String,
        regionid: String,
    }

    impl Validate for Ambiguous {
        fn validate(&self) -> Result<(), ValidationErrors> {
            Ok(())
        }
    }

    let error = loader("product_defaults_ambiguous")
        .load::<Ambiguous>()
        .expect_err("ambiguous environment keys");

    assert!(
        matches!(error, crate::LoadError::ProductDefaults(_)),
        "{error}"
    );
    assert!(error.to_string().contains("`regionId`"), "{error}");
    assert!(error.to_string().contains("`regionid`"), "{error}");
}
