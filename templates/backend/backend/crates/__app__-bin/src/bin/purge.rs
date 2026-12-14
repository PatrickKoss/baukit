use std::{
    env,
    error::Error,
    io::{self, Write as _},
};

use baukit_config::{BaukitConfig, CHECK_CONFIG_FLAG, Environment};
use baukit_core::clock::SystemClock;
use baukit_ops::maintenance::MaintenanceReport;
use baukit_runtime::{ProcessKind, ServiceInfo, build_info};
use baukit_telemetry::{Telemetry, TelemetryBuilder, tracing};

use {{ context.app_crate }}_bin::{ProductConfig, config_loader, maintenance};

const PRODUCT: &str = "{{ context.app_name }}";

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
    let telemetry = init_telemetry(&config)?;
    let result = purge(&config).await;
    if let Err(error) = tokio::task::spawn_blocking(move || telemetry.shutdown()).await? {
        tracing::warn!(message = "telemetry shutdown failed", error = %error);
    }
    result
}

fn init_telemetry(config: &BaukitConfig<ProductConfig>) -> Result<Telemetry, Box<dyn Error>> {
    let service_info = ServiceInfo::new(
        PRODUCT,
        ProcessKind::Worker,
        build_info!(),
        config.environment,
    );
    let mut builder = TelemetryBuilder::new(service_info.telemetry_identity().clone())
        .sampling_ratio(config.telemetry.trace_sampling_ratio)
        .log_format(config.telemetry.log_format);
    if let Some(endpoint) = &config.telemetry.otlp_endpoint {
        builder = builder.otlp_endpoint(endpoint);
    }
    Ok(builder.init()?)
}

async fn purge(config: &BaukitConfig<ProductConfig>) -> Result<(), Box<dyn Error>> {
    let mut database = config
        .database
        .clone()
        .ok_or("the purge requires database configuration")?;
    database.max_connections = 1;
    database.min_connections = 0;
    let pool = baukit_ops::connect_with_backoff(&database, config.startup.budget).await?;
    let report = maintenance(&pool).run(&SystemClock, || false).await;
    pool.close().await;
    print(&report)?;
    if !report.is_complete() {
        return Err("a purge failed".into());
    }
    if report.findings() > 0 {
        return Err("every purge ran, but a table has problems that need a person".into());
    }
    Ok(())
}

fn print(report: &MaintenanceReport) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    for purged in report.tables() {
        writeln!(stdout, "{purged}")?;
    }
    Ok(())
}
