use std::fs;

use serde::{Deserialize, Serialize};

use super::{TestDirectory, run_env_helper};
use crate::{BaukitConfig, ConfigLoader, Environment, LoadError, Validate, ValidationErrors};

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct Product {
    suite: Suite,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct Suite {
    allow_loopback: bool,
    allow_origins: Vec<String>,
}

impl Validate for Product {
    fn validate(&self) -> Result<(), ValidationErrors> {
        Ok(())
    }
}

fn load(
    environment: Environment,
    configure: impl Fn(ConfigLoader) -> ConfigLoader,
) -> Result<BaukitConfig<Product>, LoadError> {
    let directory = TestDirectory::new();
    let file = directory.path().join("settings.toml");
    fs::write(
        &file,
        "[suite]\nallow_loopback = true\nallow_origins = [\"a\"]\n",
    )
    .expect("write settings");
    let loader = ConfigLoader::new("relaxation", environment)
        .expect("loader")
        .without_dotenv()
        .local_file(file);
    configure(loader).load()
}

#[test]
fn a_true_allow_setting_starts_only_in_local() {
    assert!(load(Environment::Local, |loader| loader).is_ok());
    for environment in [
        Environment::Testing,
        Environment::Staging,
        Environment::Production,
    ] {
        let error = load(environment, |loader| loader).expect_err("refused");
        assert!(matches!(error, LoadError::Validation(_)));
        let message = error.to_string();
        assert!(
            message.contains("(1 error(s))\n- product.suite.allow_loopback: must not be true"),
            "{message}"
        );
    }
}

#[test]
fn a_reason_lets_the_setting_start_and_a_blank_one_does_not() {
    let config = load(Environment::Production, |loader| {
        loader.allow_outside_local("suite.allow_loopback", "peers run beside this process")
    })
    .expect("allowed with a reason");
    assert!(config.product.suite.allow_loopback);

    let error = load(Environment::Production, |loader| {
        loader.allow_outside_local("suite.allow_loopback", " ")
    })
    .expect_err("blank reason");
    assert!(error.to_string().contains("without a reason"), "{error}");
}

#[test]
fn every_spelling_of_true_in_a_variable_is_refused() {
    for value in ["true", "TRUE", "1", "yes"] {
        run_env_helper(
            "relaxation::variable_helper",
            &[("RELAXATION__SUITE__ALLOW_LOOPBACK", value)],
        );
    }
}

#[test]
fn variable_helper() {
    if std::env::var_os("BAUKIT_CONFIG_ENV_HELPER").is_none() {
        return;
    }
    let error = ConfigLoader::new("relaxation", Environment::Staging)
        .expect("loader")
        .without_local_file()
        .load::<Product>()
        .expect_err("refused");
    assert!(
        error.to_string().contains("suite.allow_loopback"),
        "{error}"
    );
}
