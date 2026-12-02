//! `[continuity]` in `baukit.toml`: the recovery time and recovery point objectives of a product.

use std::fmt;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

pub const DEFAULT_RTO: &str = "4h";
pub const DEFAULT_RPO: &str = "15m";

const SECONDS_PER_MINUTE: u64 = 60;
const SECONDS_PER_HOUR: u64 = 60 * SECONDS_PER_MINUTE;
const SECONDS_PER_DAY: u64 = 24 * SECONDS_PER_HOUR;

/// Recovery objectives. `rto` is the longest outage the product accepts, `rpo` the longest window
/// of committed writes it accepts to lose.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContinuityManifest {
    pub rto: RecoveryDuration,
    pub rpo: RecoveryDuration,
}

impl ContinuityManifest {
    /// # Errors
    ///
    /// Fails when the RTO is zero: no restore finishes instantly.
    pub fn validate(&self) -> Result<()> {
        if self.rto.seconds() == 0 {
            bail!("continuity.rto must be longer than 0s");
        }
        Ok(())
    }
}

/// A whole number followed by `s`, `m`, `h` or `d`, such as `15m`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct RecoveryDuration {
    seconds: u64,
    unit: Unit,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Unit {
    Seconds,
    Minutes,
    Hours,
    Days,
}

impl Unit {
    const fn from_suffix(suffix: char) -> Option<Self> {
        match suffix {
            's' => Some(Self::Seconds),
            'm' => Some(Self::Minutes),
            'h' => Some(Self::Hours),
            'd' => Some(Self::Days),
            _ => None,
        }
    }

    const fn suffix(self) -> char {
        match self {
            Self::Seconds => 's',
            Self::Minutes => 'm',
            Self::Hours => 'h',
            Self::Days => 'd',
        }
    }

    const fn seconds(self) -> u64 {
        match self {
            Self::Seconds => 1,
            Self::Minutes => SECONDS_PER_MINUTE,
            Self::Hours => SECONDS_PER_HOUR,
            Self::Days => SECONDS_PER_DAY,
        }
    }
}

impl RecoveryDuration {
    #[must_use]
    pub const fn seconds(self) -> u64 {
        self.seconds
    }

    /// # Errors
    ///
    /// Fails unless `text` is digits followed by one of `s`, `m`, `h` or `d`.
    pub fn parse(text: &str) -> Result<Self> {
        let Some(suffix) = text.chars().last() else {
            bail!("an empty duration; write a number and a unit, such as `15m`");
        };
        let (Some(unit), Some(number)) = (Unit::from_suffix(suffix), text.strip_suffix(suffix))
        else {
            bail!("duration `{text}` needs a unit of `s`, `m`, `h` or `d`, such as `15m`");
        };
        if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
            bail!("duration `{text}` must be a whole number followed by its unit, such as `15m`");
        }
        let count: u64 = number
            .parse()
            .with_context(|| format!("duration `{text}` is too large"))?;
        let seconds = count
            .checked_mul(unit.seconds())
            .with_context(|| format!("duration `{text}` is too large"))?;
        Ok(Self { seconds, unit })
    }
}

impl TryFrom<String> for RecoveryDuration {
    type Error = anyhow::Error;

    fn try_from(text: String) -> Result<Self> {
        Self::parse(&text)
    }
}

impl From<RecoveryDuration> for String {
    fn from(duration: RecoveryDuration) -> Self {
        duration.to_string()
    }
}

impl fmt::Display for RecoveryDuration {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.seconds / self.unit.seconds();
        write!(formatter, "{count}{}", self.unit.suffix())
    }
}

/// The `[continuity]` block `baukit new` writes for a product with a backend.
#[must_use]
pub fn default_section() -> String {
    format!(
        "\n# Recovery objectives for the product database. `baukit check` requires them for a backend,\n\
# and docs/runbooks/disaster-recovery.md says how a restore drill proves them.\n\
[continuity]\n\
rto = \"{DEFAULT_RTO}\"\n\
rpo = \"{DEFAULT_RPO}\"\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_section(source: &str) -> Result<ContinuityManifest> {
        #[derive(Deserialize)]
        struct Wrapper {
            continuity: ContinuityManifest,
        }
        let wrapper: Wrapper = toml::from_str(source)?;
        wrapper.continuity.validate()?;
        Ok(wrapper.continuity)
    }

    #[test]
    fn durations_parse_each_unit_into_seconds() -> Result<()> {
        assert_eq!(RecoveryDuration::parse("45s")?.seconds(), 45);
        assert_eq!(RecoveryDuration::parse("15m")?.seconds(), 900);
        assert_eq!(RecoveryDuration::parse("4h")?.seconds(), 14_400);
        assert_eq!(RecoveryDuration::parse("2d")?.seconds(), 172_800);
        assert_eq!(RecoveryDuration::parse("0s")?.seconds(), 0);
        Ok(())
    }

    #[test]
    fn durations_keep_the_unit_they_were_written_in() -> Result<()> {
        assert_eq!(RecoveryDuration::parse("90m")?.to_string(), "90m");
        Ok(())
    }

    #[test]
    fn durations_without_a_number_or_unit_are_rejected() {
        for text in ["", "15", "m", "1.5h", "-1h", "15 m", "1w", "1H"] {
            assert!(
                RecoveryDuration::parse(text).is_err(),
                "`{text}` should not parse"
            );
        }
    }

    #[test]
    fn durations_that_overflow_are_rejected() {
        assert!(RecoveryDuration::parse("99999999999999999999d").is_err());
        assert!(RecoveryDuration::parse("999999999999999999d").is_err());
    }

    #[test]
    fn the_default_section_parses_and_validates() -> Result<()> {
        let continuity = parse_section(&default_section())?;
        assert_eq!(continuity.rto.to_string(), DEFAULT_RTO);
        assert_eq!(continuity.rpo.to_string(), DEFAULT_RPO);
        Ok(())
    }

    #[test]
    fn a_zero_rto_is_rejected_and_a_zero_rpo_is_allowed() -> Result<()> {
        let error = parse_section("[continuity]\nrto = \"0s\"\nrpo = \"0s\"\n")
            .err()
            .context("a zero RTO must fail")?;
        assert!(error.to_string().contains("continuity.rto"));
        let continuity = parse_section("[continuity]\nrto = \"30m\"\nrpo = \"0s\"\n")?;
        assert_eq!(continuity.rpo.seconds(), 0);
        Ok(())
    }

    #[test]
    fn unknown_or_missing_keys_are_rejected() {
        assert!(parse_section("[continuity]\nrto = \"1h\"\n").is_err());
        assert!(parse_section("[continuity]\nrto = \"1h\"\nrpo = \"5m\"\nmtd = \"1d\"\n").is_err());
    }
}
