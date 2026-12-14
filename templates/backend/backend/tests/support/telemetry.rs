use std::{error::Error, sync::LazyLock};

use baukit_runtime::{DeploymentEnvironment, ProcessKind, ServiceInfo, build_info};
use baukit_telemetry::{PrometheusHandle, TelemetryBuilder};

pub fn service_info() -> ServiceInfo {
    ServiceInfo::new(
        "{{ context.app_name }}",
        ProcessKind::Api,
        build_info!(),
        DeploymentEnvironment::Local,
    )
}

/// Telemetry installs process-global recorders, so every test in this binary shares one handle.
static PROMETHEUS: LazyLock<Result<PrometheusHandle, String>> = LazyLock::new(|| {
    TelemetryBuilder::new(service_info().telemetry_identity().clone())
        .filter("off")
        .init()
        .map(|telemetry| telemetry.prometheus_handle().clone())
        .map_err(|error| error.to_string())
});

pub fn prometheus_handle() -> Result<PrometheusHandle, Box<dyn Error>> {
    Ok(PROMETHEUS.as_ref().map_err(Clone::clone)?.clone())
}

/// Tracing caches callsite interest process-wide while each capture is thread-local, so tests
/// that capture install the global telemetry first and run one at a time.
pub static CAPTURE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
