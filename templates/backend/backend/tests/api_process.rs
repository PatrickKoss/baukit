{% if not context.auth_enabled %}use std::{error::Error, time::Duration};

use baukit_config::ShutdownConfig;

use crate::support::{
    database,
    service_process::{ServiceProcess, config_env, free_loopback_address},
};

const EXIT_MARGIN: Duration = Duration::from_secs(10);

#[tokio::test]
#[ignore = "requires a reachable Docker daemon; run explicitly for PostgreSQL verification"]
async fn api_binary_starts_with_defaults_and_drains_on_sigterm() -> Result<(), Box<dyn Error>> {
    let fixture = database::options()?.start().await?;
    let database_url = database::app_url(&fixture)?;
    let http = free_loopback_address(&[])?;
    let ops = free_loopback_address(&[http])?;
    let workdir = tempfile::tempdir()?;
    let env = [
        (config_env("DATABASE__URL"), database_url.to_owned()),
        (config_env("HTTP__BIND_ADDRESS"), http.ip().to_string()),
        (config_env("HTTP__PORT"), http.port().to_string()),
        (config_env("OPS__BIND_ADDRESS"), ops.ip().to_string()),
        (config_env("OPS__PORT"), ops.port().to_string()),
    ];

    let mut api = ServiceProcess::spawn(env!("CARGO_BIN_EXE_api"), workdir.path(), &env)?;
    api.wait_until_ready(ops).await?;
    api.terminate()?;
    let drain_timeout = ShutdownConfig::default().drain_timeout;
    let status = api.wait_for_exit(drain_timeout + EXIT_MARGIN).await?;
    if !status.success() {
        return Err(api.failure(&format!("exited with {status} after SIGTERM")));
    }
    drop(fixture);
    Ok(())
}
{% endif -%}
