use crate::domain::{
    PeerRegistry, PeerRegistrySettings, PeerUrls, SUITE_INITIAL_REPLAY_DAYS, SUITE_MAX_REPLAY_DAYS,
    SuiteDataError,
};
use baukit_config::{Validate, ValidationError, ValidationErrors};
#[cfg(feature = "runtime")]
use baukit_credential_vault::managed::{ManagedKeys, PostgresKeyRingStore};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;

/// Put this section in the product settings as `suite` to load `<PREFIX>__SUITE__*`.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
#[non_exhaustive]
pub struct SuiteConfig {
    #[serde(deserialize_with = "empty_string_as_none")]
    pub public_api_url: Option<String>,
    #[serde(deserialize_with = "empty_string_as_none")]
    pub public_web_url: Option<String>,
    pub peers: BTreeMap<String, PeerUrls>,
    #[serde(deserialize_with = "flexible_bool")]
    pub allow_loopback: bool,
    /// Accept `<scheme>-dev` native return URLs. Set it only in local and dev environments.
    #[serde(deserialize_with = "flexible_bool")]
    pub allow_dev_scheme: bool,
    pub initial_replay_days: u32,
    #[serde(deserialize_with = "flexible_bool")]
    pub share_xp: bool,
    #[serde(deserialize_with = "empty_string_as_none")]
    pub identity_domain: Option<String>,
    pub identity_claim: String,
}
impl Default for SuiteConfig {
    fn default() -> Self {
        Self {
            public_api_url: None,
            public_web_url: None,
            peers: BTreeMap::new(),
            allow_loopback: false,
            allow_dev_scheme: false,
            initial_replay_days: SUITE_INITIAL_REPLAY_DAYS,
            share_xp: true,
            identity_domain: None,
            identity_claim: "suite_sub".into(),
        }
    }
}
impl SuiteConfig {
    /// # Errors
    ///
    /// `SuiteDataError::InvalidRegistry` when `peers_json` does not parse or holds invalid metadata,
    /// `UnknownPeer` when `own_app` or a configured peer is missing from it or a configured peer is
    /// `own_app`, and `InvalidUrl` for an unacceptable URL, including loopback when not allowed.
    pub fn registry(
        &self,
        own_app: &str,
        peers_json: &str,
    ) -> Result<PeerRegistry, SuiteDataError> {
        PeerRegistry::new(
            own_app,
            peers_json,
            PeerRegistrySettings {
                public_api_url: self.public_api_url.clone(),
                public_web_url: self.public_web_url.clone(),
                peers: self.peers.clone(),
                allow_loopback: self.allow_loopback,
                allow_dev_scheme: self.allow_dev_scheme,
            },
        )
    }
    /// Validate the embedded registry and require encryption whenever suite mode is active.
    ///
    /// # Errors
    ///
    /// Returns `ValidationErrors` when a field fails validation, the peer registry is invalid, or peers
    /// are configured without managed data keys.
    #[cfg(feature = "runtime")]
    pub fn validate_for(
        &self,
        own_app: &str,
        peers_json: &str,
        keys: Option<&ManagedKeys<PostgresKeyRingStore>>,
    ) -> Result<(), ValidationErrors> {
        self.validate()?;
        let registry = self.registry(own_app, peers_json).map_err(|error| {
            ValidationErrors::new(vec![ValidationError::new("suite", error.to_string())])
        })?;
        if !registry.standalone() && keys.is_none() {
            return Err(ValidationErrors::new(vec![ValidationError::new(
                "suite",
                "Suite mode requires managed data keys",
            )]));
        }
        Ok(())
    }
}
impl Validate for SuiteConfig {
    fn validate(&self) -> Result<(), ValidationErrors> {
        let mut errors = Vec::new();
        for (peer, urls) in &self.peers {
            if let Some(value) = &urls.authorize_url
                && crate::domain::validate_authorize_url(value, self.allow_loopback, peer).is_err()
            {
                errors.push(ValidationError::new(
                    format!("suite.peers.{peer}.authorize_url"),
                    "must be absolute HTTPS or enabled loopback HTTP, without credentials, query or fragment",
                ));
            }
        }
        if self.initial_replay_days > SUITE_MAX_REPLAY_DAYS {
            errors.push(ValidationError::new(
                "suite.initial_replay_days",
                "must be at most 365",
            ));
        }
        if self.identity_claim.is_empty()
            || self.identity_claim.len() > 128
            || self.identity_claim.chars().any(char::is_control)
        {
            errors.push(ValidationError::new(
                "suite.identity_claim",
                "invalid claim",
            ));
        }
        if self.identity_domain.as_ref().is_some_and(|domain| {
            domain.is_empty()
                || domain.len() > 128
                || domain.trim() != domain
                || domain.contains('|')
                || domain.chars().any(char::is_control)
        }) {
            errors.push(ValidationError::new(
                "suite.identity_domain",
                "invalid identity domain",
            ));
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(ValidationErrors::new(errors))
        }
    }
}
pub(crate) fn empty_string_as_none<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.filter(|value| !value.is_empty()))
}

fn flexible_bool<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Input {
        Bool(bool),
        Text(String),
    }
    match Input::deserialize(deserializer)? {
        Input::Bool(value) => Ok(value),
        Input::Text(value) if value.is_empty() => Ok(false),
        Input::Text(value) => value.parse().map_err(serde::de::Error::custom),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default, Deserialize, Serialize)]
    struct Product {
        suite: SuiteConfig,
    }
    impl Validate for Product {
        fn validate(&self) -> Result<(), ValidationErrors> {
            self.suite.validate()
        }
    }
    #[test]
    fn standard_nested_environment_loads_the_suite_section() {
        const CHILD: &str = "BAUKIT_SUITE_CONFIG_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let result =
                std::process::Command::new(std::env::current_exe().expect("test executable"))
                    .args([
                        "--exact",
                        "config::tests::standard_nested_environment_loads_the_suite_section",
                    ])
                    .env(CHILD, "1")
                    .env(
                        "SUITE_CONFIG_TEST__SUITE__PUBLIC_API_URL",
                        "https://alpha.example/api/v1",
                    )
                    .env(
                        "SUITE_CONFIG_TEST__SUITE__PUBLIC_WEB_URL",
                        "https://alpha.example",
                    )
                    .env(
                        "SUITE_CONFIG_TEST__SUITE__PEERS__BETA__API_URL",
                        "https://beta.example/api/v1",
                    )
                    .env(
                        "SUITE_CONFIG_TEST__SUITE__PEERS__BETA__WEB_URL",
                        "https://beta.example",
                    )
                    .env(
                        "SUITE_CONFIG_TEST__SUITE__PEERS__BETA__AUTHORIZE_URL",
                        "https://account.example/portal/suite/authorize/beta/",
                    )
                    .env("SUITE_CONFIG_TEST__SUITE__ALLOW_LOOPBACK", "")
                    .env("SUITE_CONFIG_TEST__SUITE__SHARE_XP", "")
                    .env("SUITE_CONFIG_TEST__SUITE__INITIAL_REPLAY_DAYS", "42")
                    .env("SUITE_CONFIG_TEST__SUITE__IDENTITY_DOMAIN", "shared")
                    .env("SUITE_CONFIG_TEST__SUITE__IDENTITY_CLAIM", "sub")
                    .output()
                    .expect("child config test");
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stdout)
            );
            return;
        }
        let config = baukit_config::ConfigLoader::new(
            "suite-config-test",
            baukit_config::Environment::Local,
        )
        .expect("loader")
        .without_dotenv()
        .without_local_file()
        .load::<Product>()
        .expect("load");
        let suite = config.product.suite;
        assert_eq!(
            suite.peers["beta"].authorize_url.as_deref(),
            Some("https://account.example/portal/suite/authorize/beta/")
        );
        assert_eq!(suite.initial_replay_days, 42);
        assert!(!suite.share_xp);
        assert!(!suite.allow_loopback);
        assert_eq!(suite.identity_domain.as_deref(), Some("shared"));
        assert_eq!(suite.identity_claim, "sub");
        assert!(
            !suite
                .registry(
                    "alpha",
                    include_str!("../../../../fixtures/suite-events/v1/peers.json")
                )
                .expect("registry")
                .standalone()
        );
    }
    #[derive(Deserialize, Serialize)]
    #[serde(default)]
    struct SubClaimProduct {
        suite: SuiteConfig,
    }
    impl Default for SubClaimProduct {
        fn default() -> Self {
            let suite = SuiteConfig {
                identity_claim: "sub".into(),
                peers: BTreeMap::from([(
                    "beta".into(),
                    PeerUrls::new("https://beta.example/api/v1", "https://beta.example"),
                )]),
                ..SuiteConfig::default()
            };
            Self { suite }
        }
    }
    impl Validate for SubClaimProduct {
        fn validate(&self) -> Result<(), ValidationErrors> {
            self.suite.validate()
        }
    }
    #[test]
    fn product_default_claim_survives_a_sibling_environment_key() {
        const CHILD: &str = "BAUKIT_SUITE_PRODUCT_DEFAULT_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let result =
                std::process::Command::new(std::env::current_exe().expect("test executable"))
                    .args([
                        "--exact",
                        "config::tests::product_default_claim_survives_a_sibling_environment_key",
                    ])
                    .env(CHILD, "1")
                    .env("SUITE_DEFAULT_TEST__SUITE__ALLOW_LOOPBACK", "true")
                    .output()
                    .expect("child config test");
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stdout)
            );
            return;
        }
        let suite = baukit_config::ConfigLoader::new(
            "suite-default-test",
            baukit_config::Environment::Local,
        )
        .expect("loader")
        .without_dotenv()
        .without_local_file()
        .load::<SubClaimProduct>()
        .expect("load")
        .product
        .suite;
        assert!(suite.allow_loopback);
        assert_eq!(suite.identity_claim, "sub");
        assert_eq!(
            suite.peers["beta"].web_url.as_deref(),
            Some("https://beta.example")
        );
        assert_eq!(suite.public_api_url, None);
    }
    #[test]
    fn serialized_section_round_trips_through_its_deserializer() {
        let mut original = SubClaimProduct::default().suite;
        original.share_xp = false;
        original.identity_domain = Some("shared".into());
        let value = serde_json::to_value(&original).expect("serialize");
        let restored: SuiteConfig = serde_json::from_value(value).expect("deserialize");
        assert_eq!(restored.identity_claim, "sub");
        assert!(!restored.share_xp);
        assert_eq!(restored.identity_domain.as_deref(), Some("shared"));
        assert_eq!(restored.peers, original.peers);
    }
    #[test]
    fn config_load_rejects_invalid_hosted_urls_including_inactive_peers() {
        const CHILD: &str = "BAUKIT_SUITE_INVALID_URL_CHILD";
        if std::env::var_os(CHILD).is_none() {
            for url in [
                "/suite/authorize/beta",
                "//account.example/suite/authorize/beta",
                "https:account.example/suite/authorize/beta",
                "http://account.example/suite/authorize/beta",
                "ftp://account.example/suite/authorize/beta",
                "https://user:secret@account.example/suite/authorize/beta",
                "https://user@account.example/suite/authorize/beta",
                "https://@account.example/suite/authorize/beta",
                "https://account.example/suite/authorize/beta?",
                "https://account.example/suite/authorize/beta?existing=value",
                "https://account.example/suite/authorize/beta#",
                "https://account.example/suite/authorize/beta#fragment",
                " https://account.example/suite/authorize/beta",
                "https://account.example/\nsuite/authorize/beta",
            ] {
                let result = std::process::Command::new(std::env::current_exe().expect("test executable"))
                    .args(["--exact", "config::tests::config_load_rejects_invalid_hosted_urls_including_inactive_peers"])
                    .env(CHILD, "1")
                    .env("SUITE_INVALID_TEST__SUITE__PEERS__BETA__AUTHORIZE_URL", url)
                    .output().expect("child test");
                assert!(
                    result.status.success(),
                    "URL {url:?}: {}",
                    String::from_utf8_lossy(&result.stdout)
                );
                assert!(
                    String::from_utf8_lossy(&result.stdout)
                        .lines()
                        .any(|line| line == "running 1 test"),
                    "child must run exactly one test for URL {url:?}"
                );
            }
            return;
        }
        let result = baukit_config::ConfigLoader::new(
            "suite-invalid-test",
            baukit_config::Environment::Local,
        )
        .expect("loader")
        .without_dotenv()
        .without_local_file()
        .load::<Product>();
        let Err(error) = result else {
            panic!("accepted invalid hosted URL");
        };
        assert!(
            error.to_string().contains("suite.peers.beta.authorize_url"),
            "{error}"
        );
    }

    #[test]
    fn hosted_urls_preserve_paths_and_require_explicit_loopback_http() {
        for (url, loopback, valid) in [
            (
                "https://account.example/portal/suite/authorize/beta/",
                false,
                true,
            ),
            ("http://localhost:4100/suite/authorize/beta", false, false),
            ("http://localhost:4100/suite/authorize/beta", true, true),
            ("http://127.5.4.3:4100/suite/authorize/beta", true, true),
            ("http://[::1]:4100/suite/authorize/beta", true, true),
            ("http://account.example/suite/authorize/beta", true, false),
        ] {
            let config: SuiteConfig = serde_json::from_value(serde_json::json!({
                "allow_loopback": loopback,
                "peers":{"beta":{"authorize_url":url}}
            }))
            .expect("config");
            assert_eq!(config.validate().is_ok(), valid, "{url}");
            assert_eq!(
                config
                    .registry(
                        "alpha",
                        include_str!("../../../../fixtures/suite-events/v1/peers.json")
                    )
                    .is_ok(),
                valid,
                "{url}"
            );
        }
    }

    #[test]
    fn booleans_accept_empty_strings_and_preserve_boolean_values() {
        for (value, expected) in [
            (serde_json::json!(""), false),
            (serde_json::json!("false"), false),
            (serde_json::json!("true"), true),
            (serde_json::json!(false), false),
            (serde_json::json!(true), true),
        ] {
            let config: SuiteConfig = serde_json::from_value(
                serde_json::json!({"share_xp":value,"allow_loopback":value}),
            )
            .expect("bool");
            assert_eq!(config.share_xp, expected);
            assert_eq!(config.allow_loopback, expected);
        }
        for value in [
            serde_json::json!("yes"),
            serde_json::json!(1),
            serde_json::Value::Null,
        ] {
            assert!(
                serde_json::from_value::<SuiteConfig>(serde_json::json!({"share_xp":value}))
                    .is_err()
            );
        }
        let defaults: SuiteConfig = serde_json::from_str("{}").expect("defaults");
        assert!(defaults.share_xp);
        assert!(!defaults.allow_loopback);
    }
    #[test]
    fn settings_reject_invalid_identity_and_replay_and_require_data_keys() {
        for days in [366, u32::MAX] {
            assert!(
                SuiteConfig {
                    initial_replay_days: days,
                    ..SuiteConfig::default()
                }
                .validate()
                .is_err()
            );
        }
        for domain in ["padded ", "with|separator", "\n"] {
            assert!(
                SuiteConfig {
                    identity_domain: Some(domain.into()),
                    ..SuiteConfig::default()
                }
                .validate()
                .is_err()
            );
        }
        let empty: SuiteConfig =
            serde_json::from_str(r#"{"public_api_url":"","identity_domain":""}"#)
                .expect("empty optional settings");
        assert!(empty.public_api_url.is_none());
        assert!(empty.identity_domain.is_none());
        let peers = include_str!("../../../../fixtures/suite-events/v1/peers.json");
        assert!(empty.validate_for("alpha", peers, None).is_ok());
        let active = SuiteConfig {
            public_api_url: Some("https://alpha.example/api/v1".into()),
            public_web_url: Some("https://alpha.example".into()),
            peers: BTreeMap::from([(
                "beta".into(),
                PeerUrls {
                    api_url: Some("https://beta.example/api/v1".into()),
                    web_url: Some("https://beta.example".into()),
                    authorize_url: None,
                },
            )]),
            ..SuiteConfig::default()
        };
        assert!(active.validate_for("alpha", peers, None).is_err());
    }
}
