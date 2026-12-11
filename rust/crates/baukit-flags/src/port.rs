use std::future::Future;

use crate::{
    context::EvaluationContext,
    ofrep::FlagdOfrep,
    result::FlagResult,
    static_flags::StaticFlags,
    telemetry,
    value::{FlagDefault, FlagKey, FlagType},
};

/// Evaluates feature flags.
///
/// Evaluation never fails: on any error the result holds the caller's default
/// with reason [`Reason::Error`](crate::Reason::Error).
pub trait FlagPort {
    /// Evaluates `key` for `context`, falling back to `default`.
    fn evaluate<T: FlagType>(
        &self,
        key: &str,
        default: T,
        context: &EvaluationContext,
    ) -> impl Future<Output = FlagResult<T>> + Send;

    /// Evaluates a declared flag with its own default.
    fn flag<D: FlagDefault>(
        &self,
        flag: FlagKey<D>,
        context: &EvaluationContext,
    ) -> impl Future<Output = FlagResult<D::Value>> + Send {
        self.evaluate(flag.key(), flag.default_value(), context)
    }
}

/// The flag adapter a product selected at startup.
///
/// Every evaluation adds a `feature_flag.evaluation` event to the current span
/// and increments
/// [`FEATURE_FLAG_EVALUATIONS_TOTAL`](crate::FEATURE_FLAG_EVALUATIONS_TOTAL).
#[derive(Debug)]
pub enum Flags {
    /// Values fixed at startup.
    Static(StaticFlags),
    /// A flagd OFREP endpoint.
    Flagd(Box<FlagdOfrep>),
}

const STATIC_PROVIDER: &str = "static";
const FLAGD_PROVIDER: &str = "flagd";

impl FlagPort for Flags {
    async fn evaluate<T: FlagType>(
        &self,
        key: &str,
        default: T,
        context: &EvaluationContext,
    ) -> FlagResult<T> {
        let (provider, result) = match self {
            Self::Static(flags) => (STATIC_PROVIDER, flags.resolve(key, default, context)),
            Self::Flagd(flags) => (FLAGD_PROVIDER, flags.resolve(key, default, context).await),
        };
        telemetry::record(provider, &result);
        result
    }
}
