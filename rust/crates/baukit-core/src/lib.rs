//! Dependency-light shared vocabulary for Baukit crates and services.
//!
//! This crate is the canonical home for dependency-light process vocabulary and
//! runtime-neutral measurements shared across crate boundaries. It deliberately
//! contains no telemetry exporters, async runtime, HTTP framework, operational
//! routing, or product policy. Higher-level Baukit crates re-export established
//! compatibility types from their own APIs.
//!
//! The `clock` module holds the [`clock::Clock`] port for wall and monotonic
//! time. The `rng` module holds the [`rng::Rng`] port for jitter and
//! scheduling and the [`rng::SecretRng`] port for tokens and secrets.
//! The `export` module encodes CSV with spreadsheet formula neutralization.
//! The optional `pagination` feature adds keyset pagination types that domain
//! crates can use without an HTTP framework. The optional `media-grants`
//! feature adds HMAC-SHA256 signed media grants that an edge verifier checks.
//! The optional `webhook-signature` feature adds the `baukit-webhook-v1`
//! signature that webhook senders apply and receivers verify.
//! The optional `sqlx-postgres` feature adds `savepoint::Savepoint`, the
//! functions that lend a transaction to other code and check it afterwards, and
//! `answer_limit`, which bounds how long background work waits for the database.
//! It and `capture` use Tokio.

#![deny(missing_docs)]

#[cfg(feature = "sqlx-postgres")]
pub mod answer_limit;
#[cfg(feature = "capture")]
pub mod capture;
pub mod clock;
pub mod export;
pub mod fake;
pub mod limits;
pub mod maintenance;
#[cfg(feature = "media-grants")]
pub mod media_grant;
#[cfg(feature = "pagination")]
pub mod pagination;
pub mod refusal;
pub mod rng;
#[cfg(feature = "sqlx-postgres")]
pub mod savepoint;
#[cfg(feature = "webhook-signature")]
pub mod webhook_signature;

use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The deployment environment attached to configuration and telemetry signals.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DeploymentEnvironment {
    /// A developer workstation or other local process.
    #[default]
    Local,
    /// A deployed environment used for integration and acceptance testing.
    Testing,
    /// A deployed pre-production process.
    Staging,
    /// A deployed production process.
    Production,
}

impl DeploymentEnvironment {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Testing => "testing",
            Self::Staging => "staging",
            Self::Production => "production",
        }
    }
}

impl fmt::Display for DeploymentEnvironment {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for DeploymentEnvironment {
    type Err = ParseEnvironmentError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "local" => Ok(Self::Local),
            "testing" => Ok(Self::Testing),
            "staging" => Ok(Self::Staging),
            "production" => Ok(Self::Production),
            _ => Err(ParseEnvironmentError(value.to_owned())),
        }
    }
}

/// An error returned when a deployment environment name is not supported.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
#[error("unsupported environment `{0}`; expected local, testing, staging, or production")]
pub struct ParseEnvironmentError(String);

/// Selection policy for the stdout log formatter.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    /// Select JSON for deployed environments, and pretty output locally.
    #[default]
    Auto,
    /// Always emit newline-delimited JSON.
    Json,
    /// Always emit human-readable pretty output.
    Pretty,
}

impl LogFormat {
    /// Resolves [`LogFormat::Auto`] for a deployment environment.
    #[must_use]
    pub const fn resolve(self, environment: DeploymentEnvironment) -> Self {
        match (self, environment) {
            (Self::Auto, DeploymentEnvironment::Local) => Self::Pretty,
            (
                Self::Auto,
                DeploymentEnvironment::Testing
                | DeploymentEnvironment::Staging
                | DeploymentEnvironment::Production,
            ) => Self::Json,
            (explicit, _) => explicit,
        }
    }
}

/// The kind of process being identified and instrumented.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProcessKind {
    /// A public or internal HTTP API process.
    Api,
    /// A background worker process.
    Worker,
    /// A database migration process.
    Migrate,
    /// A data seeding process.
    Seed,
    /// A long-running process deployed apart from the product's own services, such as an in-cluster collector.
    Agent,
}

impl ProcessKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Api => "api",
            Self::Worker => "worker",
            Self::Migrate => "migrate",
            Self::Seed => "seed",
            Self::Agent => "agent",
        }
    }
}

impl fmt::Display for ProcessKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Stable identity and build metadata for one running process.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ServiceIdentity {
    product: String,
    process: ProcessKind,
    version: String,
    commit: String,
    environment: DeploymentEnvironment,
}

impl ServiceIdentity {
    /// Creates a service identity.
    pub fn new(
        product: impl Into<String>,
        process: ProcessKind,
        version: impl Into<String>,
        commit: impl Into<String>,
        environment: DeploymentEnvironment,
    ) -> Self {
        Self {
            product: product.into(),
            process,
            version: version.into(),
            commit: commit.into(),
            environment,
        }
    }

    /// Returns the stable product identifier.
    pub fn product(&self) -> &str {
        &self.product
    }

    /// Returns this process's kind.
    pub const fn process(&self) -> ProcessKind {
        self.process
    }

    /// Returns the Cargo package version.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Returns the short source-control commit identifier.
    pub fn commit(&self) -> &str {
        &self.commit
    }

    /// Returns the deployment environment.
    pub const fn environment(&self) -> DeploymentEnvironment {
        self.environment
    }

    /// Composes the OpenTelemetry `service.name` value.
    pub fn service_name(&self) -> String {
        format!("{}-{}", self.product, self.process)
    }
}

/// Immutable version-control and compiler metadata for a process build.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BuildInfo {
    version: String,
    commit: String,
    rust_version: String,
}

impl BuildInfo {
    /// Creates build metadata from values supplied by a build pipeline.
    pub fn new(
        version: impl Into<String>,
        commit: impl Into<String>,
        rust_version: impl Into<String>,
    ) -> Self {
        Self {
            version: version.into(),
            commit: commit.into(),
            rust_version: rust_version.into(),
        }
    }

    /// Returns the Cargo package version.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Returns the source-control commit identifier.
    pub fn commit(&self) -> &str {
        &self.commit
    }

    /// Returns the Rust compiler version used for the build.
    pub fn rust_version(&self) -> &str {
        &self.rust_version
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_vocabulary_follows_the_telemetry_contract() {
        let identity = ServiceIdentity::new(
            "orders",
            ProcessKind::Api,
            "1.2.3",
            "abc123",
            DeploymentEnvironment::Production,
        );

        assert_eq!(identity.service_name(), "orders-api");
        assert_eq!(identity.environment().to_string(), "production");
        assert_eq!(
            LogFormat::Auto.resolve(DeploymentEnvironment::Production),
            LogFormat::Json
        );
    }

    #[test]
    fn deployment_environments_parse_display_and_serialize() {
        for (text, environment) in [
            ("local", DeploymentEnvironment::Local),
            ("testing", DeploymentEnvironment::Testing),
            ("staging", DeploymentEnvironment::Staging),
            ("production", DeploymentEnvironment::Production),
        ] {
            assert_eq!(text.parse::<DeploymentEnvironment>(), Ok(environment));
            assert_eq!(environment.to_string(), text);
            assert_eq!(
                serde_json::to_string(&environment).expect("serialize environment"),
                format!("\"{text}\"")
            );
            assert_eq!(
                serde_json::from_str::<DeploymentEnvironment>(&format!("\"{text}\""))
                    .expect("deserialize environment"),
                environment
            );
        }
    }
}

// Compiles the README's examples so they cannot drift from the API.
#[doc = include_str!("../README.md")]
#[cfg(doctest)]
struct ReadmeDoctests;
