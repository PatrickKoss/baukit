//! Layered, validated configuration conventions for Baukit services.
//!
//! [`ConfigLoader`] applies configuration in this order: the product's serialized
//! `Default` and the standard serde defaults,
//! an optional local file, the files in the directory `<PREFIX>_SECRETS_DIR` names,
//! then environment variables. Each file is named like the variable it replaces, such
//! as `MYAPP__DATABASE__URL`, and holds its exact value. Environment variables use
//! an application prefix and a double-underscore separator, such as
//! `MYAPP__HTTP__PORT=8080`. A local `.env` file is loaded only when the loader's
//! deployment [`Environment`] is [`Environment::Local`].
//! Collection-valued environment variables use JSON array syntax, for example
//! `MYAPP__HTTP__CORS_ALLOWED_ORIGINS=["https://app.example.com"]`. Scalar
//! environment values retain their exact source strings, including values that
//! look numeric, so secret-string preservation is unchanged.
//! `http.cors_allowed_origins` is registered automatically; product collection
//! fields must be declared with [`ConfigLoader::environment_collection`].
//!
//! An environment variable or secret file under the prefix that no field reads does not stop the
//! process. [`BaukitConfig::unknown_keys`] names it.
//!
//! A [`LiveSecret`] field loaded with [`ConfigLoader::load_reloadable`] follows its
//! secret file while the process runs. Every other setting needs a restart.
//!
//! Durations in the standard sections are represented as [`Duration`] values and
//! deserialize from integer seconds.
//!
//! Shared environment and log-format vocabulary lives in the dependency-light
//! `baukit-core` crate and is re-exported here. This lets configuration and
//! telemetry use identical types without making configuration depend on the
//! OpenTelemetry exporter stack.
//!
//! # Example
//!
//! ```no_run
//! use baukit_config::{BaukitConfig, ConfigLoader, Environment, Validate, ValidationErrors};
//! use serde::{Deserialize, Serialize};
//!
//! #[derive(Debug, Default, Deserialize, Serialize)]
//! #[serde(default)]
//! struct ProductConfig {
//!     feature_name: Option<String>,
//! }
//!
//! impl Validate for ProductConfig {
//!     fn validate(&self) -> Result<(), ValidationErrors> {
//!         Ok(())
//!     }
//! }
//!
//! let config: BaukitConfig<ProductConfig> =
//!     ConfigLoader::new("myapp", Environment::Local)?.load()?;
//! # Ok::<(), baukit_config::LoadError>(())
//! ```

#![deny(missing_docs)]

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    net::{IpAddr, Ipv4Addr},
    path::PathBuf,
    time::Duration,
};

pub use baukit_core::{
    DeploymentEnvironment, DeploymentEnvironment as Environment, LogFormat, ParseEnvironmentError,
};
use config::{Value, ValueKind};
use serde::{Deserialize, Deserializer};
use thiserror::Error;
use zeroize::Zeroize;

/// Flag that makes a process binary load its configuration and exit.
///
/// The binary fails when the configuration does not load or [`BaukitConfig::unknown_keys`] has
/// entries. It connects to nothing, so a pipeline can run it with the environment of a deployment
/// and placeholder secrets.
pub const CHECK_CONFIG_FLAG: &str = "--check-config";

const DEFAULT_LOCAL_FILE: &str = "config/local.toml";
const DEFAULT_DOTENV_FILE: &str = ".env";
const REDACTED: &str = "[redacted]";

/// A secret value whose formatted representations never reveal its contents.
///
/// The inner value is zeroized when the wrapper is dropped. Access is deliberately
/// named [`Secret::expose`] so reviews can find places where secrets are revealed.
pub struct Secret<T: Zeroize>(T);

impl<T: Zeroize> Secret<T> {
    /// Wraps a value as a secret.
    pub fn new(value: T) -> Self {
        Self(value)
    }

    /// Deliberately exposes a shared reference to the secret value.
    pub fn expose(&self) -> &T {
        &self.0
    }
}

impl<T> Clone for Secret<T>
where
    T: Clone + Zeroize,
{
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T: Zeroize> fmt::Debug for Secret<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(REDACTED)
    }
}

impl<T: Zeroize> fmt::Display for Secret<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(REDACTED)
    }
}

impl<T: Zeroize> Drop for Secret<T> {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl<'de, T> Deserialize<'de> for Secret<T>
where
    T: Deserialize<'de> + Zeroize,
{
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        T::deserialize(deserializer).map(Self)
    }
}

/// Configuration for the separate operations listener.
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct OpsConfig {
    /// Address on which health, readiness, and metrics endpoints listen.
    pub bind_address: IpAddr,
    /// TCP port for the operations listener.
    pub port: u16,
    /// Bearer token for operator routes such as `PUT /ops/log-level`. Unset turns them off.
    /// The routes read it on every request, so a reload replaces it without a restart.
    pub admin_token: Option<LiveSecret>,
}

impl Default for OpsConfig {
    fn default() -> Self {
        Self {
            bind_address: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            port: 9090,
            admin_token: None,
        }
    }
}

impl Validate for OpsConfig {
    fn validate(&self) -> Result<(), ValidationErrors> {
        let mut errors = Vec::new();
        require_non_zero(self.port, "port", &mut errors);
        validation_result(errors)
    }
}

/// Resource identity values consumed by telemetry initialization.
///
/// Deployment environment is carried by [`BaukitConfig::environment`]. Fields
/// remain optional because version and commit are commonly injected from build
/// metadata rather than a configuration file.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct TelemetryResourceConfig {
    /// OpenTelemetry `service.name`, conventionally `<product>-<process>`.
    pub service_name: Option<String>,
    /// OpenTelemetry `service.version`, normally the Cargo package version.
    pub service_version: Option<String>,
    /// Baukit `service.commit`, normally a short build-time Git SHA.
    pub service_commit: Option<String>,
    /// Stable product identity shared by all of the product's processes.
    pub product: Option<String>,
}

impl Validate for TelemetryResourceConfig {
    fn validate(&self) -> Result<(), ValidationErrors> {
        let mut errors = Vec::new();
        validate_optional_text(self.service_name.as_deref(), "service_name", &mut errors);
        validate_optional_text(
            self.service_version.as_deref(),
            "service_version",
            &mut errors,
        );
        validate_optional_text(
            self.service_commit.as_deref(),
            "service_commit",
            &mut errors,
        );
        validate_optional_text(self.product.as_deref(), "product", &mut errors);
        validation_result(errors)
    }
}

/// Configuration for traces and log rendering.
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct TelemetryConfig {
    /// OTLP endpoint, defaulting from `OTEL_EXPORTER_OTLP_ENDPOINT` when set.
    pub otlp_endpoint: Option<String>,
    /// Trace sampling ratio in the inclusive range `0.0..=1.0`.
    pub trace_sampling_ratio: f64,
    /// Optional log rendering override.
    pub log_format: LogFormat,
    /// Standard telemetry resource identity attributes.
    pub resource: TelemetryResourceConfig,
}

impl Default for TelemetryConfig {
    fn default() -> Self {
        Self {
            otlp_endpoint: std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT").ok(),
            trace_sampling_ratio: 1.0,
            log_format: LogFormat::Auto,
            resource: TelemetryResourceConfig::default(),
        }
    }
}

impl Validate for TelemetryConfig {
    fn validate(&self) -> Result<(), ValidationErrors> {
        let mut errors = Vec::new();
        validate_optional_text(self.otlp_endpoint.as_deref(), "otlp_endpoint", &mut errors);
        if !self.trace_sampling_ratio.is_finite()
            || !(0.0..=1.0).contains(&self.trace_sampling_ratio)
        {
            errors.push(ValidationError::new(
                "trace_sampling_ratio",
                "must be a finite value between 0.0 and 1.0",
            ));
        }
        extend_validation(&mut errors, self.resource.validate(), Some("resource"));
        validation_result(errors)
    }
}

/// Configuration for graceful shutdown.
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct ShutdownConfig {
    /// Maximum time allowed for draining work, in integer seconds on input.
    #[serde(with = "duration_seconds")]
    pub drain_timeout: Duration,
}

/// Fits the default 30 second request timeout plus a 3 second telemetry flush
/// reserve, so `baukit_runtime::DrainBudget` accepts the defaults.
const DEFAULT_DRAIN_TIMEOUT: Duration = Duration::from_secs(35);

impl Default for ShutdownConfig {
    fn default() -> Self {
        Self {
            drain_timeout: DEFAULT_DRAIN_TIMEOUT,
        }
    }
}

impl Validate for ShutdownConfig {
    fn validate(&self) -> Result<(), ValidationErrors> {
        let mut errors = Vec::new();
        require_non_zero(self.drain_timeout.as_secs(), "drain_timeout", &mut errors);
        validation_result(errors)
    }
}

/// Standard Baukit sections plus flattened, product-specific configuration.
///
/// Product fields live at the top level beside `http`, `ops`, optional `database`,
/// `rate_limit`, `telemetry`, `shutdown`, and `startup`, while validation errors are prefixed with
/// `product.` to distinguish their ownership. Product types derive `Serialize`
/// and use `#[serde(default)]`: [`ConfigLoader::load`] layers the serialized
/// `T::default()` under the file and environment, so omitted keys keep the
/// product's defaults. Mark secret fields `#[serde(skip_serializing)]`.
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct BaukitConfig<T: Default> {
    /// Deployment environment fixed by [`ConfigLoader`] at bootstrap.
    pub environment: Environment,
    /// Public HTTP listener settings.
    pub http: HttpConfig,
    /// Separate operations listener settings.
    pub ops: OpsConfig,
    /// Optional database connection and pool settings.
    ///
    /// Omit the section for database-free services. When present, omitted
    /// fields inside the section retain [`DatabaseConfig`] defaults.
    pub database: Option<DatabaseConfig>,
    /// Redis-backed identity and client-IP rate limiting.
    pub rate_limit: RateLimitConfig,
    /// Logging, tracing, and telemetry identity settings.
    pub telemetry: TelemetryConfig,
    /// Graceful shutdown settings.
    pub shutdown: ShutdownConfig,
    /// Dependency wait budget at startup.
    pub startup: StartupConfig,
    /// Environment variables and secret files under the prefix that nothing reads.
    #[serde(skip)]
    pub unknown_keys: UnknownKeys,
    /// Product-owned extension fields, flattened into the top-level document.
    #[serde(flatten)]
    pub product: T,
}

impl<T: Default> Default for BaukitConfig<T> {
    fn default() -> Self {
        Self {
            environment: Environment::default(),
            http: HttpConfig::default(),
            ops: OpsConfig::default(),
            database: None,
            rate_limit: RateLimitConfig::default(),
            telemetry: TelemetryConfig::default(),
            shutdown: ShutdownConfig::default(),
            startup: StartupConfig::default(),
            unknown_keys: UnknownKeys::default(),
            product: T::default(),
        }
    }
}

impl<T> Validate for BaukitConfig<T>
where
    T: Default + Validate,
{
    fn validate(&self) -> Result<(), ValidationErrors> {
        let mut errors = Vec::new();
        extend_validation(&mut errors, self.http.validate(), Some("http"));
        extend_validation(&mut errors, self.ops.validate(), Some("ops"));
        if let Some(database) = &self.database {
            extend_validation(&mut errors, database.validate(), Some("database"));
            extend_validation(
                &mut errors,
                database.validate_request_timeout(self.http.request_timeout),
                Some("database"),
            );
        }
        extend_validation(
            &mut errors,
            self.rate_limit.validate_in(self.environment),
            Some("rate_limit"),
        );
        extend_validation(&mut errors, self.telemetry.validate(), Some("telemetry"));
        extend_validation(&mut errors, self.shutdown.validate(), Some("shutdown"));
        extend_validation(&mut errors, self.startup.validate(), Some("startup"));
        extend_validation(&mut errors, self.product.validate(), Some("product"));
        validation_result(errors)
    }
}

/// A type that checks its configuration invariants before startup.
pub trait Validate {
    /// Returns every validation problem found, rather than stopping at the first.
    ///
    /// # Errors
    ///
    /// Returns [`ValidationErrors`] holding one entry per invalid field.
    fn validate(&self) -> Result<(), ValidationErrors>;
}

impl Validate for () {
    fn validate(&self) -> Result<(), ValidationErrors> {
        Ok(())
    }
}

/// One actionable configuration validation problem.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
#[error("{path}: {message}")]
pub struct ValidationError {
    path: String,
    message: String,
}

impl ValidationError {
    /// Creates an error for a field path and an actionable message.
    pub fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
        }
    }

    /// Returns the field path associated with this error.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Returns the actionable message associated with this error.
    pub fn message(&self) -> &str {
        &self.message
    }

    fn with_prefix(mut self, prefix: &str) -> Self {
        self.path = if self.path.is_empty() {
            prefix.to_owned()
        } else {
            format!("{prefix}.{}", self.path)
        };
        self
    }
}

/// An aggregate of all configuration validation problems.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
#[error("{rendered}")]
pub struct ValidationErrors {
    errors: Vec<ValidationError>,
    rendered: String,
}

impl ValidationErrors {
    /// Creates an aggregate from validation problems.
    ///
    /// Callers should return `Ok(())` instead when `errors` is empty.
    pub fn new(errors: Vec<ValidationError>) -> Self {
        let mut rendered = format!(
            "configuration validation failed ({} error(s))",
            errors.len()
        );
        for error in &errors {
            rendered.push_str("\n- ");
            rendered.push_str(&error.to_string());
        }
        Self { errors, rendered }
    }

    /// Returns all collected validation problems.
    pub fn errors(&self) -> &[ValidationError] {
        &self.errors
    }

    /// Consumes the aggregate and returns its individual problems.
    pub fn into_errors(self) -> Vec<ValidationError> {
        self.errors
    }
}

/// Loads a [`BaukitConfig`] using the Baukit precedence and naming conventions.
#[derive(Clone, Debug)]
pub struct ConfigLoader {
    prefix: String,
    environment: Environment,
    local_file: Option<PathBuf>,
    dotenv_file: Option<PathBuf>,
    environment_collections: BTreeSet<String>,
    allowed_outside_local: BTreeMap<String, String>,
    read_elsewhere: BTreeMap<String, String>,
    required: BTreeSet<String>,
    secrets_dir: Option<PathBuf>,
}

impl ConfigLoader {
    /// Creates a loader for an application and deployment environment.
    ///
    /// ASCII letters are uppercased and `-` becomes `_`, so `my-app` uses the
    /// `MY_APP__` prefix. Other characters are rejected.
    ///
    /// # Errors
    ///
    /// Returns [`LoadError::InvalidPrefix`] when `app_name` is empty or contains a
    /// character other than ASCII letters, digits, `_` and `-`.
    pub fn new(app_name: &str, environment: Environment) -> Result<Self, LoadError> {
        let prefix = normalize_prefix(app_name)?;
        Ok(Self {
            prefix,
            environment,
            local_file: Some(PathBuf::from(DEFAULT_LOCAL_FILE)),
            dotenv_file: Some(PathBuf::from(DEFAULT_DOTENV_FILE)),
            environment_collections: BTreeSet::from(["http.cors_allowed_origins".to_owned()]),
            allowed_outside_local: BTreeMap::new(),
            read_elsewhere: BTreeMap::new(),
            required: BTreeSet::new(),
            secrets_dir: None,
        })
    }

    /// Replaces the optional local configuration-file path.
    #[must_use]
    pub fn local_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.local_file = Some(path.into());
        self
    }

    /// Disables the local configuration-file layer.
    #[must_use]
    pub fn without_local_file(mut self) -> Self {
        self.local_file = None;
        self
    }

    /// Replaces the local dotenv-file path.
    ///
    /// This path is ignored unless the loader environment is local.
    #[must_use]
    pub fn dotenv_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.dotenv_file = Some(path.into());
        self
    }

    /// Disables dotenv loading, including in the local environment.
    #[must_use]
    pub fn without_dotenv(mut self) -> Self {
        self.dotenv_file = None;
        self
    }

    /// Reads secret files from `path` instead of the directory `<PREFIX>_SECRETS_DIR` names.
    #[must_use]
    pub fn secrets_dir(mut self, path: impl Into<PathBuf>) -> Self {
        self.secrets_dir = Some(path.into());
        self
    }

    /// Returns the normalized environment-variable prefix without its separator.
    pub fn environment_prefix(&self) -> &str {
        &self.prefix
    }

    /// Registers a product collection field for JSON-array environment input.
    ///
    /// Use its configuration path after prefix/separator normalization, such as
    /// `allowed_tags` or `notifications.channels`. The standard
    /// `http.cors_allowed_origins` field is registered automatically. Other
    /// environment values remain literal strings, even when they contain valid
    /// JSON array syntax.
    #[must_use]
    pub fn environment_collection(mut self, path: impl Into<String>) -> Self {
        self.environment_collections
            .insert(path.into().to_ascii_lowercase());
        self
    }

    /// Accepts in staging and production a setting that is safe only in local.
    ///
    /// A setting whose name starts with `allow_` turns a check off. Outside the local
    /// environment, loading fails when one is true. It also fails when `database.url`,
    /// `database.listen_url` or `rate_limit.redis_url` points at this host, which is right only
    /// for a proxy beside the process. The reason lifts only that rule: an address that
    /// [`ConfigLoader::requires_database`] or [`ConfigLoader::requires_redis`] makes mandatory
    /// must still be set. `path` is the configuration path, such as
    /// `auth.allow_missing_azp`, and `reason` says why a deployment may run with it. A blank
    /// reason is refused.
    #[must_use]
    pub fn allow_outside_local(
        mut self,
        path: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        self.allowed_outside_local
            .insert(path.into().to_lowercase(), reason.into());
        self
    }

    /// Declares a key that other code reads, so it does not count as unknown.
    ///
    /// Several processes can share one prefix, and code can read a variable without this loader.
    /// `path` is the configuration path of the key, such as `content.seed_on_start`, or of a
    /// section. `reason` says who reads it. With a blank reason the key stays unknown.
    #[must_use]
    pub fn read_elsewhere(mut self, path: impl Into<String>, reason: impl Into<String>) -> Self {
        self.read_elsewhere
            .insert(path.into().to_lowercase(), reason.into());
        self
    }

    /// Refuses to load outside local unless a source sets `database.url`.
    ///
    /// Call it in each process that uses PostgreSQL.
    #[must_use]
    pub fn requires_database(mut self) -> Self {
        self.required
            .insert(backing_address::DATABASE_URL.to_owned());
        self
    }

    /// Refuses to load outside local unless a source sets `rate_limit.redis_url`.
    ///
    /// Call it in each process that uses the Redis rate-limit store. Without it, such a process
    /// falls back to the default address on localhost.
    #[must_use]
    pub fn requires_redis(mut self) -> Self {
        self.required.insert(backing_address::REDIS_URL.to_owned());
        self
    }

    /// Loads, deserializes, and validates a standard configuration plus product fields.
    ///
    /// The serialized `T::default()` is the lowest source, below the local file
    /// and the environment. A key left unset keeps the product's own default at
    /// every nesting level, so `MYAPP__SUITE__ALLOW_LOOPBACK=true` does not reset
    /// the other `suite` fields to the section type's `Default`.
    ///
    /// `T` and every section it embeds must serialize to a form their own
    /// `Deserialize` accepts. `None` values are left out of that layer. Keys under
    /// the standard sections (`http`, `ops`, ...) are dropped, so product
    /// defaults never shadow them. Environment keys arrive lowercased and are
    /// matched back to mixed-case keys of the default layer, so
    /// `MYAPP__CLIENT__REGIONID` sets a `client` field renamed to `regionId`. A key
    /// the default layer never writes (`skip_serializing` or a skipped
    /// `skip_serializing_if`) keeps the lowercased spelling and cannot be set from
    /// the environment under a mixed-case rename. Two keys that differ only by case fail with
    /// [`LoadError::ProductDefaults`].
    ///
    /// Secret fields do not implement `Serialize`. Mark them
    /// `#[serde(skip_serializing)]`. They get no default layer and fall back to
    /// their serde default as before.
    ///
    /// # Errors
    ///
    /// Returns [`LoadError::Dotenv`] when a present dotenv file cannot be read or
    /// parsed, [`LoadError::ProductDefaults`] when `T::default()` does not
    /// serialize or writes the same key twice, [`LoadError::Configuration`] when a secret file cannot be read, the sources cannot be merged or
    /// do not deserialize into the standard or product fields, and
    /// [`LoadError::Validation`] when the loaded configuration fails validation, when a setting
    /// needs [`ConfigLoader::allow_outside_local`], or when a required address is missing outside
    /// local. Keys that nothing reads are no error. [`BaukitConfig::unknown_keys`] names them.
    pub fn load<T>(&self) -> Result<BaukitConfig<T>, LoadError>
    where
        T: Default + Validate + serde::Serialize + serde::de::DeserializeOwned,
    {
        self.load_dotenv()?;
        let files = self.secrets_directory().read_all(&self.prefix)?;
        Layers::capture::<T>(self, files)?.assemble(BTreeMap::new())
    }

    /// Loads like [`ConfigLoader::load`] and keeps the [`LiveSecret`] fields current.
    ///
    /// A `LiveSecret` field whose value comes from the secrets directory changes when
    /// [`SecretReloader::poll`] publishes a new version of its file. One whose value comes
    /// from the environment, the local file or a default never changes. Every other field
    /// keeps its startup value, including a plain [`Secret`]. [`ConfigLoader::load`] returns
    /// `LiveSecret` fields that never change.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`ConfigLoader::load`].
    pub fn load_reloadable<T>(&self) -> Result<(BaukitConfig<T>, SecretReloader), LoadError>
    where
        T: Default + Validate + serde::Serialize + serde::de::DeserializeOwned,
    {
        self.load_dotenv()?;
        let directory = self.secrets_directory();
        let files = directory.read_all(&self.prefix)?;
        reload::start(directory, Layers::capture::<T>(self, files)?)
    }

    fn secrets_directory(&self) -> SecretsDirectory {
        match &self.secrets_dir {
            Some(path) => SecretsDirectory::at(path.clone()),
            None => SecretsDirectory::from_environment(&self.prefix),
        }
    }

    fn load_dotenv(&self) -> Result<(), LoadError> {
        if self.environment != Environment::Local {
            return Ok(());
        }
        let Some(path) = &self.dotenv_file else {
            return Ok(());
        };
        match dotenvy::from_path(path) {
            Ok(_) => Ok(()),
            Err(dotenvy::Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(())
            }
            Err(source) => Err(LoadError::Dotenv {
                path: path.clone(),
                source,
            }),
        }
    }
}

fn json_to_config_value(value: serde_json::Value, origin: Option<&String>) -> Value {
    let kind = match value {
        serde_json::Value::Null => ValueKind::Nil,
        serde_json::Value::Bool(value) => ValueKind::Boolean(value),
        serde_json::Value::Number(value) => value.as_i64().map_or_else(
            || {
                value.as_u64().map_or_else(
                    || ValueKind::Float(value.as_f64().unwrap_or_default()),
                    ValueKind::U64,
                )
            },
            ValueKind::I64,
        ),
        serde_json::Value::String(value) => ValueKind::String(value),
        serde_json::Value::Array(values) => ValueKind::Array(
            values
                .into_iter()
                .map(|value| json_to_config_value(value, origin))
                .collect(),
        ),
        serde_json::Value::Object(values) => ValueKind::Table(
            values
                .into_iter()
                .map(|(key, value)| (key, json_to_config_value(value, origin)))
                .collect(),
        ),
    };
    Value::new(origin, kind)
}

const STANDARD_KEYS: [&str; 8] = [
    "environment",
    "http",
    "ops",
    "database",
    "rate_limit",
    "telemetry",
    "shutdown",
    "startup",
];

/// An error that prevents configuration from being loaded for startup.
#[derive(Debug, Error)]
pub enum LoadError {
    /// The application name cannot be represented as an environment prefix.
    #[error("invalid application name `{app_name}` for an environment prefix: {reason}")]
    InvalidPrefix {
        /// Application name supplied by the caller.
        app_name: String,
        /// Explanation of the accepted prefix syntax.
        reason: &'static str,
    },
    /// A local dotenv file exists but cannot be loaded.
    #[error("failed to load dotenv file `{path}`: {source}")]
    Dotenv {
        /// Dotenv path being loaded.
        path: PathBuf,
        /// Underlying dotenv parser or I/O error.
        #[source]
        source: dotenvy::Error,
    },
    /// A configuration source could not be merged or deserialized.
    #[error("failed to load configuration: {0}")]
    Configuration(#[from] config::ConfigError),
    /// The product's `Default` could not be serialized into the default layer.
    #[error("failed to serialize the product configuration defaults: {0}")]
    ProductDefaults(#[source] serde_json::Error),
    /// The merged configuration violated one or more invariants.
    #[error(transparent)]
    Validation(#[from] ValidationErrors),
}

fn normalize_prefix(app_name: &str) -> Result<String, LoadError> {
    if app_name.is_empty() {
        return Err(invalid_prefix(app_name));
    }
    let mut prefix = String::with_capacity(app_name.len());
    for character in app_name.chars() {
        match character {
            'a'..='z' => prefix.push(character.to_ascii_uppercase()),
            'A'..='Z' | '0'..='9' | '_' => prefix.push(character),
            '-' => prefix.push('_'),
            _ => return Err(invalid_prefix(app_name)),
        }
    }
    Ok(prefix)
}

fn invalid_prefix(app_name: &str) -> LoadError {
    LoadError::InvalidPrefix {
        app_name: app_name.to_owned(),
        reason: "use only ASCII letters, digits, `_`, or `-`",
    }
}

fn require_non_zero<T>(value: T, path: &str, errors: &mut Vec<ValidationError>)
where
    T: Copy + Default + PartialEq,
{
    if value == T::default() {
        errors.push(ValidationError::new(path, "must be non-zero"));
    }
}

fn validate_optional_text(value: Option<&str>, path: &str, errors: &mut Vec<ValidationError>) {
    if value.is_some_and(|value| value.trim().is_empty()) {
        errors.push(ValidationError::new(path, "must not be empty when set"));
    }
}

fn validation_result(errors: Vec<ValidationError>) -> Result<(), ValidationErrors> {
    if errors.is_empty() {
        Ok(())
    } else {
        Err(ValidationErrors::new(errors))
    }
}

fn extend_validation(
    target: &mut Vec<ValidationError>,
    result: Result<(), ValidationErrors>,
    prefix: Option<&str>,
) {
    if let Err(errors) = result {
        target.extend(errors.into_errors().into_iter().map(|error| match prefix {
            Some(prefix) => error.with_prefix(prefix),
            None => error,
        }));
    }
}

mod backing_address;
mod database;
mod http;
mod layers;
mod live_secret;
mod product_defaults;
mod relaxation;
mod reload;
/// Checks of a product's configuration for its test suite.
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

use layers::Layers;
use secret_files::SecretsDirectory;

pub use database::{DatabaseConfig, DatabaseCredentials};
pub use http::{DEFAULT_HSTS_MAX_AGE, HttpConfig};
pub use live_secret::{
    LiveSecret, LiveSecretGroup, SecretGroupError, SecretGroupVersion, SecretVersion,
};
pub use reload::{PollOutcome, RejectReason, SecretReloader};
mod secret_files;
mod startup;
pub use startup::StartupConfig;
mod rate_limit;
pub use rate_limit::{RateLimitConfig, RateLimitFailMode, RateLimitScopeConfig, RedisCredentials};
mod redis_namespace;
pub use redis_namespace::validate_redis_key_namespace;
mod unknown_keys;
pub use unknown_keys::{UnknownKeys, UnknownKeysError};

mod duration_seconds {
    use std::time::Duration;

    use serde::{Deserialize, Deserializer, Serializer, ser::Error as _};

    pub(super) fn deserialize<'de, D>(deserializer: D) -> Result<Duration, D::Error>
    where
        D: Deserializer<'de>,
    {
        u64::deserialize(deserializer).map(Duration::from_secs)
    }

    pub(super) fn serialize<S>(duration: &Duration, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        if duration.subsec_nanos() != 0 {
            return Err(S::Error::custom(format!(
                "{duration:?} has a fraction of a second, but this field reads whole seconds"
            )));
        }
        serializer.serialize_u64(duration.as_secs())
    }
}

#[cfg(test)]
mod tests;

// Compiles the README's examples so they cannot drift from the API.
#[doc = include_str!("../README.md")]
#[cfg(doctest)]
struct ReadmeDoctests;
