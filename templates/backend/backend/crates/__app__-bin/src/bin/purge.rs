use std::{
    env,
    error::Error,
    io::{self, Write as _},
};

use baukit_config::{CHECK_CONFIG_FLAG, Environment};
use baukit_core::clock::SystemClock;

use {{ context.app_crate }}_bin::{ProductConfig, config_loader, maintenance};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let environment = env::var("{{ context.app_env }}_ENVIRONMENT")
        .ok()
        .map(|value| value.parse())
        .transpose()?
        .unwrap_or(Environment::Local);
    let config = config_loader(environment)?
        .requires_database()
        .load::<ProductConfig>()?;
    if env::args().any(|argument| argument == CHECK_CONFIG_FLAG) {
        return Ok(config.unknown_keys.reject()?);
    }
    if !config.unknown_keys.is_empty() {
        writeln!(
            io::stderr().lock(),
            "warning: the configuration does not read these keys: {}",
            config.unknown_keys
        )?;
    }
    let mut database = config
        .database
        .clone()
        .ok_or("the purge requires database configuration")?;
    database.max_connections = 1;
    database.min_connections = 0;
    let pool = baukit_ops::connect_with_backoff(&database, config.startup.budget).await?;
    let report = maintenance(&pool).run(&SystemClock, || false).await;
    pool.close().await;
    let mut stdout = io::stdout().lock();
    for purged in report.tables() {
        writeln!(stdout, "{purged}")?;
    }
    if !report.is_complete() {
        return Err("a purge failed".into());
    }
    Ok(())
}
