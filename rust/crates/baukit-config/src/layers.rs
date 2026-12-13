use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

use config::{Config, File, Map as ConfigMap, Source, Value, ValueKind};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{
    BaukitConfig, ConfigLoader, DatabaseConfig, Environment, HttpConfig, LoadError, OpsConfig,
    RateLimitConfig, STANDARD_KEYS, Secret, ShutdownConfig, StartupConfig, TelemetryConfig,
    Validate, ValidationError, extend_validation, http, json_to_config_value,
    live_secret::{LiveSecret, handout, placeholder},
    product_defaults::ProductDefaults,
    relaxation, validation_result,
};

/// The configuration sources as startup read them.
///
/// A reload assembles the configuration from these sources again and replaces only the live
/// secrets, so an edit of any other setting cannot make it pass or fail.
pub(crate) struct Layers {
    environment: Environment,
    defaults: Collected,
    local_file: Collected,
    variables: Collected,
    collections: BTreeSet<String>,
    mixed_case_keys: BTreeMap<String, String>,
    prefix: String,
    files: BTreeMap<String, Secret<String>>,
    allowed_outside_local: BTreeMap<String, String>,
}

impl Layers {
    pub(crate) fn capture<T: Default + Serialize>(
        loader: &ConfigLoader,
        files: BTreeMap<String, Secret<String>>,
    ) -> Result<Self, LoadError> {
        let local_file = match &loader.local_file {
            Some(path) => File::from(path.clone()).required(false).collect()?,
            None => ConfigMap::new(),
        };
        Self::new::<T>(
            loader,
            local_file,
            files,
            environment_source(&loader.prefix),
        )
    }

    /// The sources of a process that has only these settings and variables.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn isolated<T: Default + Serialize>(
        loader: &ConfigLoader,
        local_file: ConfigMap<String, Value>,
        variables: ConfigMap<String, String>,
    ) -> Result<Self, LoadError> {
        let variables = environment_source(&loader.prefix).source(Some(variables));
        Self::new::<T>(loader, local_file, BTreeMap::new(), variables)
    }

    fn new<T: Default + Serialize>(
        loader: &ConfigLoader,
        local_file: ConfigMap<String, Value>,
        files: BTreeMap<String, Secret<String>>,
        variables: config::Environment,
    ) -> Result<Self, LoadError> {
        let defaults = ProductDefaults::of::<T>()?;
        let mixed_case_keys = defaults.mixed_case_keys().clone();
        let variables = CollectionEnvironment::new(
            variables,
            loader.environment_collections.clone(),
            mixed_case_keys.clone(),
        );
        Ok(Self {
            environment: loader.environment,
            defaults: Collected(defaults.collect()?),
            local_file: Collected(local_file),
            variables: Collected(variables.collect()?),
            collections: loader.environment_collections.clone(),
            mixed_case_keys,
            prefix: loader.prefix.clone(),
            files,
            allowed_outside_local: loader.allowed_outside_local.clone(),
        })
    }

    /// Names of the files that a [`LiveSecret`] field of `T` reads.
    ///
    /// Serde does not tell a field its path, and flattened or tagged types hide it. So this
    /// assembles the configuration once per file with a placeholder as the file's value, and
    /// asks whether a `LiveSecret` in the result took it.
    pub(crate) fn live_files<T>(&self) -> Vec<String>
    where
        T: Default + DeserializeOwned,
    {
        self.files
            .iter()
            .filter(|(name, value)| {
                let probe = LiveSecret::fixed((*value).clone());
                let live = BTreeMap::from([((*name).clone(), probe.clone())]);
                self.deserialize::<T>(live)
                    .is_ok_and(|_config| probe.is_shared())
            })
            .map(|(name, _)| name.clone())
            .collect()
    }

    pub(crate) fn take_file(&mut self, name: &str) -> Option<Secret<String>> {
        self.files.remove(name)
    }

    /// Builds and validates the configuration. The entries of `live` replace the files they name.
    pub(crate) fn assemble<T>(
        &self,
        live: BTreeMap<String, LiveSecret>,
    ) -> Result<BaukitConfig<T>, LoadError>
    where
        T: Default + Validate + DeserializeOwned,
    {
        let merged = self.merge(live.keys())?;
        let relaxed = self.relaxed(&merged);
        let loaded = handout(live, || from_merged::<T>(merged))?;
        validation_result(problems(&loaded, relaxed))?;
        Ok(loaded)
    }

    /// Builds the configuration and returns it with every reason startup would refuse it.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn inspect<T>(&self) -> Result<(BaukitConfig<T>, Vec<ValidationError>), LoadError>
    where
        T: Default + Validate + DeserializeOwned,
    {
        let merged = self.merged()?;
        let relaxed = self.relaxed(&merged);
        let loaded = from_merged::<T>(merged)?;
        let problems = problems(&loaded, relaxed);
        Ok((loaded, problems))
    }

    /// Builds the configuration without validating it.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn load_unchecked<T>(&self) -> Result<BaukitConfig<T>, LoadError>
    where
        T: Default + DeserializeOwned,
    {
        from_merged(self.merged()?)
    }

    /// The sources in one tree, without live secrets.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn merged(&self) -> Result<Config, LoadError> {
        self.merge(std::iter::empty())
    }

    fn relaxed(&self, merged: &Config) -> Vec<ValidationError> {
        relaxation::unexplained(&merged.cache, self.environment, &self.allowed_outside_local)
    }

    fn deserialize<T>(
        &self,
        live: BTreeMap<String, LiveSecret>,
    ) -> Result<BaukitConfig<T>, LoadError>
    where
        T: Default + DeserializeOwned,
    {
        let merged = self.merge(live.keys())?;
        handout(live, || from_merged(merged))
    }

    fn merge<'a>(&self, live: impl Iterator<Item = &'a String>) -> Result<Config, LoadError> {
        let mut files: ConfigMap<String, String> = self
            .files
            .iter()
            .map(|(name, value)| (name.clone(), value.expose().clone()))
            .collect();
        files.extend(live.map(|name| (name.clone(), placeholder(name))));
        let files = CollectionEnvironment::new(
            environment_source(&self.prefix).source(Some(files)),
            self.collections.clone(),
            self.mixed_case_keys.clone(),
        );
        Ok(Config::builder()
            .add_source(self.defaults.clone())
            .add_source(self.local_file.clone())
            .add_source(files)
            .add_source(self.variables.clone())
            // The bootstrap environment is authoritative because it controls whether
            // reading a dotenv file is safe.
            .set_override("environment", self.environment.to_string())?
            .build()?)
    }
}

fn problems<T: Default + Validate>(
    loaded: &BaukitConfig<T>,
    mut errors: Vec<ValidationError>,
) -> Vec<ValidationError> {
    extend_validation(&mut errors, loaded.validate(), None);
    errors
}

fn environment_source(prefix: &str) -> config::Environment {
    config::Environment::with_prefix(prefix)
        .prefix_separator("__")
        .separator("__")
        // Keep the source representation intact so values destined for
        // `Secret<String>` cannot lose leading zeroes or exponent syntax.
        // `config` still converts strings when deserializing typed fields.
        .try_parsing(false)
}

fn from_merged<T>(merged: Config) -> Result<BaukitConfig<T>, LoadError>
where
    T: Default + DeserializeOwned,
{
    let standard = merged.clone().try_deserialize::<StandardConfig>()?;
    let hsts_configured = http::hsts_configured(&merged)?;
    let product = deserialize_product_config::<T>(merged.cache)?;
    Ok(BaukitConfig {
        environment: standard.environment,
        http: standard
            .http
            .with_hsts_default(standard.environment, hsts_configured),
        ops: standard.ops,
        database: standard.database,
        rate_limit: standard.rate_limit,
        telemetry: standard.telemetry,
        shutdown: standard.shutdown,
        startup: standard.startup,
        product,
    })
}

/// Values collected from a source once. `Debug` omits them because they can hold secrets.
#[derive(Clone)]
struct Collected(ConfigMap<String, Value>);

impl fmt::Debug for Collected {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Collected").finish_non_exhaustive()
    }
}

impl Source for Collected {
    fn clone_into_box(&self) -> Box<dyn Source + Send + Sync> {
        Box::new(self.clone())
    }

    fn collect(&self) -> Result<ConfigMap<String, Value>, config::ConfigError> {
        Ok(self.0.clone())
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct StandardConfig {
    environment: Environment,
    http: HttpConfig,
    ops: OpsConfig,
    database: Option<DatabaseConfig>,
    rate_limit: RateLimitConfig,
    telemetry: TelemetryConfig,
    shutdown: ShutdownConfig,
    startup: StartupConfig,
}

#[derive(Clone, Debug)]
struct CollectionEnvironment {
    inner: config::Environment,
    keys: BTreeSet<String>,
    mixed_case_keys: BTreeMap<String, String>,
}

impl CollectionEnvironment {
    fn new(
        inner: config::Environment,
        keys: BTreeSet<String>,
        mixed_case_keys: BTreeMap<String, String>,
    ) -> Self {
        Self {
            inner,
            keys,
            mixed_case_keys,
        }
    }
}

impl Source for CollectionEnvironment {
    fn clone_into_box(&self) -> Box<dyn Source + Send + Sync> {
        Box::new(self.clone())
    }

    fn collect(&self) -> Result<ConfigMap<String, Value>, config::ConfigError> {
        let mut values = ConfigMap::new();
        for (key, mut value) in self.inner.collect()? {
            if self.keys.contains(&key) {
                parse_json_array(&mut value);
            }
            let key = self.mixed_case_keys.get(&key).cloned().unwrap_or(key);
            values.insert(key, value);
        }
        Ok(values)
    }
}

fn parse_json_array(value: &mut Value) {
    let ValueKind::String(raw) = &value.kind else {
        return;
    };
    let Ok(serde_json::Value::Array(items)) = serde_json::from_str(raw) else {
        return;
    };
    let origin = value.origin().map(str::to_owned);
    value.kind = ValueKind::Array(
        items
            .into_iter()
            .map(|item| json_to_config_value(item, origin.as_ref()))
            .collect(),
    );
}

fn deserialize_product_config<T>(mut merged: Value) -> Result<T, config::ConfigError>
where
    T: Default + serde::de::DeserializeOwned,
{
    if let ValueKind::Table(table) = &mut merged.kind {
        for standard_key in STANDARD_KEYS {
            table.remove(standard_key);
        }
        if table.is_empty() {
            return Ok(T::default());
        }
    }
    merged.try_deserialize()
}
