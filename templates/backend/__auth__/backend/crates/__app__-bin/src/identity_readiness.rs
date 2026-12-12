use std::{error::Error, time::Duration};

use baukit_ops::{BackgroundProbe, ReadinessError, ReadinessRegistry};
use baukit_runtime::{LoopSpec, RestartPolicy, ShutdownToken, TaskSupervisor, supervised_loop};

use crate::IdentityErasureService;

/// Gating check that passes once the identity provider has accepted the deletion credential.
pub const IDENTITY_PROVIDER_CHECK: &str = "identity_provider";
/// Diagnostic check with the latest probe result, and the name of the loop that runs the probe.
pub const IDENTITY_PROVIDER_PROBE: &str = "identity_provider_probe";
/// How long one probe result is reused.
pub const IDENTITY_PROVIDER_PROBE_INTERVAL: Duration = Duration::from_secs(15);

const PROBE_RESTARTS: usize = 3;

/// Probes the identity provider every `interval` with the deletion credential until shutdown.
///
/// The process is not ready until one probe passes, so a wrong base URL or credential stops a
/// rollout. After that a refused credential fails only the [`IDENTITY_PROVIDER_PROBE`] diagnostic
/// and its `readiness_check_status` gauge, because every other route still works. Local stacks skip
/// the probe because they run with placeholder provider secrets.
///
/// # Errors
///
/// Returns an error when a check name is taken or `interval` is zero.
pub fn register_identity_provider_readiness(
    readiness: &ReadinessRegistry,
    service: IdentityErasureService,
    tasks: &mut TaskSupervisor,
    shutdown: &ShutdownToken,
    interval: Duration,
) -> Result<(), Box<dyn Error>> {
    let spec = LoopSpec::new(IDENTITY_PROVIDER_PROBE, interval)?;
    let probe = BackgroundProbe::new();
    readiness.register_default(IDENTITY_PROVIDER_CHECK, probe.first_success())?;
    readiness.register_diagnostic_default(IDENTITY_PROVIDER_PROBE, probe.latest())?;
    let shutdown = shutdown.child_token();
    tasks.spawn(
        IDENTITY_PROVIDER_PROBE,
        RestartPolicy::Restart {
            max_restarts: PROBE_RESTARTS,
        },
        move || {
            let (spec, service) = (spec.clone(), service.clone());
            let (probe, shutdown) = (probe.clone(), shutdown.clone());
            async move {
                supervised_loop(spec, &shutdown, || run_probe(&service, &probe)).await;
            }
        },
    );
    Ok(())
}

async fn run_probe(
    service: &IdentityErasureService,
    probe: &BackgroundProbe,
) -> Result<(), std::convert::Infallible> {
    let result = service.probe_identity_provider().await;
    probe.record(
        result.map_err(|_| ReadinessError::new("identity provider deletion is unavailable")),
    );
    Ok(())
}
