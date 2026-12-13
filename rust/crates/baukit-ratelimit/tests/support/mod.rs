use std::{error::Error, fs, path::Path, time::Duration};

use baukit_config::{
    ConfigLoader, Environment, PollOutcome, SecretReloader, Validate, ValidationErrors,
};
use baukit_ratelimit::{Quota, RateLimitOptions, RateLimitStore as _, RedisRateLimitStore};
use serde::{Deserialize, Serialize};
use tempfile::TempDir;
use tokio::time::Instant;

pub(crate) mod fake_redis;

pub(crate) type TestResult<T = ()> = Result<T, Box<dyn Error>>;

pub(crate) const MASTER_NAME: &str = "mymaster";

const PREFIX: &str = "REDIS_RELOAD__RATE_LIMIT__";
const WAIT_LIMIT: Duration = Duration::from_secs(60);
const DECISION_INTERVAL: Duration = Duration::from_millis(20);

#[derive(Default, Deserialize, Serialize)]
struct Product {}

impl Validate for Product {
    fn validate(&self) -> Result<(), ValidationErrors> {
        Ok(())
    }
}

/// A rate-limit configuration whose secrets come from files that the test can change.
pub(crate) struct LiveConfig {
    directory: TempDir,
    reloader: SecretReloader,
    pub(crate) options: RateLimitOptions,
}

impl LiveConfig {
    pub(crate) fn load(files: &[(&str, &str)]) -> TestResult<Self> {
        let directory = TempDir::new()?;
        write_files(directory.path(), files)?;
        let (config, reloader) = ConfigLoader::new("redis-reload", Environment::Local)?
            .without_local_file()
            .without_dotenv()
            .secrets_dir(directory.path())
            .load_reloadable::<Product>()?;
        Ok(Self {
            directory,
            reloader,
            options: RateLimitOptions::from_config(&config.rate_limit)?,
        })
    }

    pub(crate) fn with_password(url: &str, username: &str, password: &str) -> TestResult<Self> {
        Self::load(&[
            ("REDIS_URL", url),
            ("REDIS_CREDENTIALS__METHOD", "password"),
            ("REDIS_CREDENTIALS__USERNAME", username),
            ("REDIS_CREDENTIALS__PASSWORD", password),
        ])
    }

    pub(crate) async fn connect(&self) -> TestResult<RedisRateLimitStore> {
        Ok(RedisRateLimitStore::connect(self.options.redis_connection_settings()).await?)
    }

    pub(crate) fn change(&self, files: &[(&str, &str)]) -> TestResult {
        write_files(self.directory.path(), files)?;
        match self.reloader.poll() {
            PollOutcome::Changed(_) => Ok(()),
            outcome => Err(format!("the poll saw no valid change: {outcome:?}").into()),
        }
    }

    pub(crate) fn change_password(&self, password: &str) -> TestResult {
        self.change(&[("REDIS_CREDENTIALS__PASSWORD", password)])
    }
}

fn write_files(directory: &Path, files: &[(&str, &str)]) -> TestResult {
    for (name, value) in files {
        fs::write(directory.join(format!("{PREFIX}{name}")), value)?;
    }
    Ok(())
}

pub(crate) async fn decide(store: &RedisRateLimitStore) -> TestResult {
    let quota = Quota::new(1_000_000, Duration::from_secs(60), 0)?;
    let decision = store.check_and_consume("rl:test:reload", quota).await?;
    if decision.allowed {
        Ok(())
    } else {
        Err("the quota is used up".into())
    }
}

/// Keeps deciding until `done` and fails with the first decision that fails.
pub(crate) async fn decide_until(
    store: &RedisRateLimitStore,
    mut done: impl AsyncFnMut() -> TestResult<bool>,
) -> TestResult {
    let deadline = Instant::now() + WAIT_LIMIT;
    while !done().await? {
        if Instant::now() >= deadline {
            return Err("the awaited state never came".into());
        }
        decide(store).await?;
        tokio::time::sleep(DECISION_INTERVAL).await;
    }
    decide(store).await
}

pub(crate) async fn wait_until(mut done: impl FnMut() -> bool) -> TestResult {
    let deadline = Instant::now() + WAIT_LIMIT;
    while !done() {
        if Instant::now() >= deadline {
            return Err("the awaited state never came".into());
        }
        tokio::time::sleep(DECISION_INTERVAL).await;
    }
    Ok(())
}
