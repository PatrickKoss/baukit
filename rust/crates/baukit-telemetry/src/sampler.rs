use opentelemetry_sdk::trace::Sampler;

/// The environment variable that names the trace sampler.
pub const OTEL_TRACES_SAMPLER_ENV: &str = "OTEL_TRACES_SAMPLER";
/// The environment variable that carries the ratio of a ratio sampler.
pub const OTEL_TRACES_SAMPLER_ARG_ENV: &str = "OTEL_TRACES_SAMPLER_ARG";

/// Why `OTEL_TRACES_SAMPLER` or `OTEL_TRACES_SAMPLER_ARG` was refused.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum SamplerError {
    /// `OTEL_TRACES_SAMPLER` names a sampler Baukit does not build.
    #[error(
        "{OTEL_TRACES_SAMPLER_ENV}={0} is not one of always_on, always_off, traceidratio, \
         parentbased_always_on, parentbased_always_off or parentbased_traceidratio"
    )]
    UnknownSampler(String),
    /// `OTEL_TRACES_SAMPLER_ARG` is not a number in `0.0..=1.0`.
    #[error("{OTEL_TRACES_SAMPLER_ARG_ENV}={0} is not a ratio between 0 and 1")]
    InvalidRatio(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum RootSampler {
    AlwaysOn,
    AlwaysOff,
    Ratio(f64),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SamplerChoice {
    parent_based: bool,
    root: RootSampler,
}

impl SamplerChoice {
    pub(crate) fn into_sampler(self) -> Sampler {
        let root = match self.root {
            RootSampler::AlwaysOn => Sampler::AlwaysOn,
            RootSampler::AlwaysOff => Sampler::AlwaysOff,
            RootSampler::Ratio(ratio) => Sampler::TraceIdRatioBased(ratio),
        };
        if self.parent_based {
            Sampler::ParentBased(Box::new(root))
        } else {
            root
        }
    }
}

/// Picks the sampler from the two environment values. An unset or empty
/// `sampler` keeps the builder's parent-based `fallback_ratio`, and an unset or
/// empty `arg` gives a ratio sampler that same ratio.
pub(crate) fn resolve_sampler(
    sampler: Option<&str>,
    arg: Option<&str>,
    fallback_ratio: f64,
) -> Result<SamplerChoice, SamplerError> {
    let ratio = || parse_ratio(arg, fallback_ratio);
    let (parent_based, root) = match sampler.map(str::trim).unwrap_or_default() {
        "" => (true, ratio_root(fallback_ratio)),
        "always_on" => (false, RootSampler::AlwaysOn),
        "always_off" => (false, RootSampler::AlwaysOff),
        "traceidratio" => (false, RootSampler::Ratio(ratio()?)),
        "parentbased_always_on" => (true, RootSampler::AlwaysOn),
        "parentbased_always_off" => (true, RootSampler::AlwaysOff),
        "parentbased_traceidratio" => (true, RootSampler::Ratio(ratio()?)),
        other => return Err(SamplerError::UnknownSampler(other.to_owned())),
    };
    Ok(SamplerChoice { parent_based, root })
}

fn ratio_root(ratio: f64) -> RootSampler {
    if ratio >= 1.0 {
        RootSampler::AlwaysOn
    } else {
        RootSampler::Ratio(ratio)
    }
}

fn parse_ratio(arg: Option<&str>, fallback_ratio: f64) -> Result<f64, SamplerError> {
    let Some(arg) = arg.map(str::trim).filter(|arg| !arg.is_empty()) else {
        return Ok(fallback_ratio);
    };
    arg.parse::<f64>()
        .ok()
        .filter(|ratio| (0.0..=1.0).contains(ratio))
        .ok_or_else(|| SamplerError::InvalidRatio(arg.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choice(parent_based: bool, root: RootSampler) -> Result<SamplerChoice, SamplerError> {
        Ok(SamplerChoice { parent_based, root })
    }

    #[test]
    fn unset_or_empty_keeps_the_builder_ratio_parent_based() {
        assert_eq!(
            resolve_sampler(None, None, 1.0),
            choice(true, RootSampler::AlwaysOn)
        );
        assert_eq!(
            resolve_sampler(Some(""), None, 0.5),
            choice(true, RootSampler::Ratio(0.5))
        );
        assert_eq!(
            resolve_sampler(None, Some("0.1"), 0.5),
            choice(true, RootSampler::Ratio(0.5))
        );
    }

    #[test]
    fn each_named_sampler_resolves() {
        let cases = [
            ("always_on", false, RootSampler::AlwaysOn),
            ("always_off", false, RootSampler::AlwaysOff),
            ("traceidratio", false, RootSampler::Ratio(0.25)),
            ("parentbased_always_on", true, RootSampler::AlwaysOn),
            ("parentbased_always_off", true, RootSampler::AlwaysOff),
            ("parentbased_traceidratio", true, RootSampler::Ratio(0.25)),
        ];
        for (name, parent_based, root) in cases {
            assert_eq!(
                resolve_sampler(Some(name), Some("0.25"), 1.0),
                choice(parent_based, root),
                "{name}"
            );
        }
    }

    #[test]
    fn a_ratio_sampler_without_an_arg_takes_the_builder_ratio() {
        assert_eq!(
            resolve_sampler(Some("traceidratio"), None, 0.3),
            choice(false, RootSampler::Ratio(0.3))
        );
        assert_eq!(
            resolve_sampler(Some("parentbased_traceidratio"), Some(" "), 0.3),
            choice(true, RootSampler::Ratio(0.3))
        );
    }

    #[test]
    fn unknown_samplers_are_refused() {
        for name in ["jaeger_remote", "xray", "AlwaysOn", "always-on"] {
            assert_eq!(
                resolve_sampler(Some(name), None, 1.0),
                Err(SamplerError::UnknownSampler(name.to_owned()))
            );
        }
    }

    #[test]
    fn bad_ratios_are_refused() {
        for arg in ["abc", "-0.1", "1.5", "NaN", "inf"] {
            assert_eq!(
                resolve_sampler(Some("traceidratio"), Some(arg), 1.0),
                Err(SamplerError::InvalidRatio(arg.to_owned()))
            );
        }
    }

    #[test]
    fn the_arg_is_ignored_by_samplers_without_a_ratio() {
        assert_eq!(
            resolve_sampler(Some("always_on"), Some("abc"), 1.0),
            choice(false, RootSampler::AlwaysOn)
        );
    }

    #[test]
    fn the_choice_builds_the_matching_sdk_sampler() {
        let parent = SamplerChoice {
            parent_based: true,
            root: RootSampler::AlwaysOn,
        };
        assert!(matches!(parent.into_sampler(), Sampler::ParentBased(_)));
        let ratio = SamplerChoice {
            parent_based: false,
            root: RootSampler::Ratio(0.5),
        };
        assert!(matches!(
            ratio.into_sampler(),
            Sampler::TraceIdRatioBased(value) if value == 0.5
        ));
        assert!(matches!(
            SamplerChoice {
                parent_based: false,
                root: RootSampler::AlwaysOff
            }
            .into_sampler(),
            Sampler::AlwaysOff
        ));
    }
}
