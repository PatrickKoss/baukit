use std::{
    env,
    error::Error,
    io::{self, Write as _},
    path::PathBuf,
};

use baukit_config::{BaukitConfig, CHECK_CONFIG_FLAG, Environment};

use {{ context.app_crate }}_bin::{ProductConfig, config_loader};

const ENV_PREFIX: &str = "{{ context.app_env }}";

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let environment = env::var(format!("{ENV_PREFIX}_ENVIRONMENT"))
        .ok()
        .map(|value| value.parse())
        .transpose()?
        .unwrap_or(Environment::Local);
    let config: BaukitConfig<ProductConfig> =
        config_loader(environment)?.requires_database().load()?;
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
    let database = config.database.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "database configuration is required; set {{ context.app_env }}__DATABASE__URL",
        )
    })?;
    let pool = baukit_ops::connect_for_migrations(&database, config.startup.budget).await?;
    let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../migrations");
    let migrator = sqlx::migrate::Migrator::new(migrations.clone()).await?;
    let applied = migrator.run(&pool).await;
    match baukit_ops::repair_invalid_indexes(&pool).await {
        Ok(repair) if repair.is_empty() => {}
        Ok(repair) => writeln!(io::stdout().lock(), "{repair}")?,
        Err(error) if applied.is_err() => writeln!(io::stderr().lock(), "{error}")?,
        Err(error) => return Err(error.to_string().into()),
    }
    applied?;
    #[cfg(feature = "trace-validation")]
    baukit_trace::database::create_events_table(&pool).await?;
    pool.close().await;
    writeln!(
        io::stdout().lock(),
        "applied migrations from {}",
        migrations.display()
    )?;
    Ok(())
}
