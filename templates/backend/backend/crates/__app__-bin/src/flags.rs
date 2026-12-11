use std::error::Error;

use baukit_flags::{FlagdOfrep, Flags, StaticFlags};
use serde::{Deserialize, Serialize};
use url::Url;

/// Where the API reads feature flags. The chart sets `ofrep_url` with `flags.enabled`.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct FlagsConfig {
    /// flagd's OFREP endpoint. Unset, flags come from `BAUKIT_FLAG_*` variables and otherwise
    /// read their code defaults.
    pub ofrep_url: Option<String>,
}

/// The flag adapter for `config`: flagd over OFREP when it names an endpoint, static flags
/// from the `BAUKIT_FLAG_*` entries of `environment` otherwise.
///
/// # Errors
///
/// Returns an error when the OFREP URL does not parse or is not an endpoint the egress client
/// can reach.
pub fn feature_flags(
    config: &FlagsConfig,
    environment: impl IntoIterator<Item = (String, String)>,
) -> Result<Flags, Box<dyn Error>> {
    match &config.ofrep_url {
        Some(url) => Ok(Flags::Flagd(Box::new(FlagdOfrep::in_cluster(Url::parse(
            url,
        )?)?))),
        None => Ok(Flags::Static(
            StaticFlags::new().with_env_overrides(environment),
        )),
    }
}

#[cfg(test)]
mod tests {
    use baukit_flags::{EvaluationContext, FlagPort as _, Reason};

    use super::*;

    const KEY: &str = "example-flag";

    #[tokio::test]
    async fn without_flagd_the_environment_overrides_the_code_default() -> Result<(), Box<dyn Error>>
    {
        let context = EvaluationContext::for_subject("user-1");
        let unset = feature_flags(&FlagsConfig::default(), [])?;
        assert!(!unset.evaluate(KEY, false, &context).await.value);

        let environment = [("BAUKIT_FLAG_EXAMPLE_FLAG".to_owned(), "true".to_owned())];
        let flags = feature_flags(&FlagsConfig::default(), environment)?;
        let result = flags.evaluate(KEY, false, &context).await;
        assert!(result.value);
        assert_eq!(result.reason, Reason::Static);
        Ok(())
    }

    #[test]
    fn an_ofrep_url_selects_flagd() -> Result<(), Box<dyn Error>> {
        let config = FlagsConfig {
            ofrep_url: Some("http://flagd.local:8016".to_owned()),
        };
        assert!(matches!(feature_flags(&config, [])?, Flags::Flagd(_)));
        Ok(())
    }
}
