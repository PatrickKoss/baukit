/// Why a flag resolved to its value, as OpenFeature names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Reason {
    /// The value is fixed, as in the static adapter.
    Static,
    /// The provider returned the flag's default variant.
    Default,
    /// A targeting rule matched the context.
    TargetingMatch,
    /// A fractional split picked the variant.
    Split,
    /// The provider answered from a cache.
    Cached,
    /// The flag is disabled.
    Disabled,
    /// The provider gave no reason or one this crate does not know.
    Unknown,
    /// Evaluation failed and the caller's default was returned.
    Error,
}

impl Reason {
    /// The OpenFeature spelling, such as `TARGETING_MATCH`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Static => "STATIC",
            Self::Default => "DEFAULT",
            Self::TargetingMatch => "TARGETING_MATCH",
            Self::Split => "SPLIT",
            Self::Cached => "CACHED",
            Self::Disabled => "DISABLED",
            Self::Unknown => "UNKNOWN",
            Self::Error => "ERROR",
        }
    }

    pub(crate) fn parse(text: &str) -> Self {
        match text {
            "STATIC" => Self::Static,
            "DEFAULT" => Self::Default,
            "TARGETING_MATCH" => Self::TargetingMatch,
            "SPLIT" => Self::Split,
            "CACHED" => Self::Cached,
            "DISABLED" => Self::Disabled,
            "ERROR" => Self::Error,
            _ => Self::Unknown,
        }
    }
}

/// Why evaluation failed, as OpenFeature names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    /// The provider could not be reached or did not answer in time.
    ProviderNotReady,
    /// The provider does not know the key.
    FlagNotFound,
    /// The provider's answer did not parse.
    ParseError,
    /// The flag's value has another type than the caller asked for.
    TypeMismatch,
    /// A targeting rule needs a targeting key the context lacks.
    TargetingKeyMissing,
    /// The provider rejected the context.
    InvalidContext,
    /// Any other failure.
    General,
}

impl ErrorCode {
    /// The OpenFeature spelling, such as `FLAG_NOT_FOUND`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ProviderNotReady => "PROVIDER_NOT_READY",
            Self::FlagNotFound => "FLAG_NOT_FOUND",
            Self::ParseError => "PARSE_ERROR",
            Self::TypeMismatch => "TYPE_MISMATCH",
            Self::TargetingKeyMissing => "TARGETING_KEY_MISSING",
            Self::InvalidContext => "INVALID_CONTEXT",
            Self::General => "GENERAL",
        }
    }

    pub(crate) fn parse(text: &str) -> Self {
        match text {
            "PROVIDER_NOT_READY" => Self::ProviderNotReady,
            "FLAG_NOT_FOUND" => Self::FlagNotFound,
            "PARSE_ERROR" => Self::ParseError,
            "TYPE_MISMATCH" => Self::TypeMismatch,
            "TARGETING_KEY_MISSING" => Self::TargetingKeyMissing,
            "INVALID_CONTEXT" => Self::InvalidContext,
            _ => Self::General,
        }
    }
}

/// The outcome of one evaluation, shaped like OpenFeature's evaluation details.
///
/// Evaluation never fails: on any error `value` is the caller's default,
/// `reason` is [`Reason::Error`] and `error_code` says why.
#[derive(Debug, Clone, PartialEq)]
pub struct FlagResult<T> {
    /// The flag key.
    pub key: String,
    /// The resolved value, or the default on error.
    pub value: T,
    /// The variant name the provider picked, if any.
    pub variant: Option<String>,
    /// Why the flag resolved to `value`.
    pub reason: Reason,
    /// Why evaluation failed, when `reason` is [`Reason::Error`].
    pub error_code: Option<ErrorCode>,
}

impl<T> FlagResult<T> {
    pub(crate) fn resolved(key: &str, value: T, variant: Option<String>, reason: Reason) -> Self {
        Self {
            key: key.to_owned(),
            value,
            variant,
            reason,
            error_code: None,
        }
    }

    pub(crate) fn failed(key: &str, default: T, code: ErrorCode) -> Self {
        Self {
            key: key.to_owned(),
            value: default,
            variant: None,
            reason: Reason::Error,
            error_code: Some(code),
        }
    }
}
