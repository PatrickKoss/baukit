use std::collections::BTreeSet;

use baukit_config::ValidationError;
use baukit_data_subject::consent::{ConsentError, ConsentPolicy, PolicyVersion, Purpose};
use serde::{Deserialize, Serialize};

/// The consent policy the `/me/consents` routes enforce. Purposes are lowercase codes; the
/// exempt list holds strictly necessary purposes and is configuration, not code.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct ConsentConfig {
    pub policy_version: String,
    pub purposes: Vec<String>,
    pub exempt_purposes: Vec<String>,
    /// Purposes a `Sec-GPC: 1` request withdraws. Keep it equal to the web and mobile clients'.
    pub global_privacy_control_purposes: Vec<String>,
}

impl Default for ConsentConfig {
    fn default() -> Self {
        Self {
            policy_version: "1".to_owned(),
            purposes: codes(&["necessary", "analytics", "sale", "share"]),
            exempt_purposes: codes(&["necessary"]),
            global_privacy_control_purposes: codes(&["analytics", "sale", "share"]),
        }
    }
}

impl ConsentConfig {
    /// # Errors
    ///
    /// Returns the first invalid code, or a policy whose lists do not fit together.
    pub fn policy(&self) -> Result<ConsentPolicy, ConsentError> {
        ConsentPolicy::new(
            PolicyVersion::new(&self.policy_version)?,
            purposes(&self.purposes)?,
            purposes(&self.exempt_purposes)?,
            purposes(&self.global_privacy_control_purposes)?,
        )
    }

    pub(crate) fn validation_error(&self) -> Option<ValidationError> {
        self.policy()
            .err()
            .map(|error| ValidationError::new("consent", error.to_string()))
    }
}

fn codes(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn purposes(values: &[String]) -> Result<BTreeSet<Purpose>, ConsentError> {
    values.iter().map(|value| Purpose::new(value)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_policy_exempts_necessary_and_lets_gpc_cover_the_rest() -> Result<(), ConsentError> {
        let policy = ConsentConfig::default().policy()?;
        let necessary = Purpose::new("necessary")?;
        let sale = Purpose::new("sale")?;
        assert!(policy.exempt().contains(&necessary));
        assert!(!policy.covered_by_global_privacy_control(&necessary));
        assert!(policy.covered_by_global_privacy_control(&sale));
        Ok(())
    }

    #[test]
    fn overlapping_or_unknown_purposes_fail_validation() {
        let overlap = ConsentConfig {
            exempt_purposes: codes(&["necessary", "sale"]),
            ..ConsentConfig::default()
        };
        let unknown = ConsentConfig {
            global_privacy_control_purposes: codes(&["profiling"]),
            ..ConsentConfig::default()
        };
        let free_text = ConsentConfig {
            purposes: codes(&["Jane Doe"]),
            ..ConsentConfig::default()
        };
        for config in [overlap, unknown, free_text] {
            assert!(config.validation_error().is_some(), "{config:?}");
        }
        assert!(ConsentConfig::default().validation_error().is_none());
    }
}
