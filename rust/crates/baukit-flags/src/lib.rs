//! Typed feature flags behind a port.
//!
//! [`FlagPort`] mirrors OpenFeature's evaluation details: each call returns a
//! [`FlagResult`] with the value, variant, [`Reason`] and, on failure, an
//! [`ErrorCode`]. Evaluation never fails; a missing flag, a wrong type or an
//! unreachable provider yields the caller's default with [`Reason::Error`].
//!
//! [`Flags`] selects the adapter at startup:
//!
//! - [`StaticFlags`] holds values from pairs, a flagd flag file or
//!   `BAUKIT_FLAG_*` environment variables, for products without flagd;
//! - [`FlagdOfrep`] calls flagd's OFREP endpoint through `baukit-egress`, so a
//!   flipped kill switch takes effect without a restart.
//!
//! Every evaluation adds a `feature_flag.evaluation` event to the current span
//! and increments `baukit_feature_flag_evaluations_total{key,variant,reason}`.
//!
//! ```rust
//! use baukit_flags::{EvaluationContext, FlagKey, FlagPort, Flags, StaticFlags};
//!
//! const NEW_CHECKOUT: FlagKey<bool> = FlagKey::new("new-checkout", false);
//!
//! # async fn run() {
//! let flags = Flags::Static(StaticFlags::new().with_value("new-checkout", true));
//! let context = EvaluationContext::for_subject("user-1");
//! assert!(flags.flag(NEW_CHECKOUT, &context).await.value);
//! # }
//! ```

#![deny(missing_docs)]

mod context;
mod ofrep;
mod port;
mod result;
mod static_flags;
mod telemetry;
mod value;

pub use context::EvaluationContext;
pub use ofrep::{FlagdOfrep, FlagdOfrepError, OFREP_DESTINATION};
pub use port::{FlagPort, Flags};
pub use result::{ErrorCode, FlagResult, Reason};
pub use static_flags::{ENV_PREFIX, StaticFlags, StaticFlagsError};
pub use telemetry::FEATURE_FLAG_EVALUATIONS_TOTAL;
pub use value::{FlagDefault, FlagKey, FlagType};

// Compiles the README's examples so they cannot drift from the API.
#[doc = include_str!("../README.md")]
#[cfg(doctest)]
struct ReadmeDoctests;
