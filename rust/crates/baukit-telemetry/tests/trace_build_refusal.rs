#![cfg(test)]
//! A `trace-validation` build refuses staging and production at `init`.
use baukit_telemetry::{
    DeploymentEnvironment, ProcessKind, ServiceIdentity, TRACE_VALIDATION_BUILD, TelemetryBuilder,
    TelemetryError, refuse_trace_build_in_release,
};

#[test]
fn trace_builds_are_refused_only_in_release_environments() {
    for environment in [
        DeploymentEnvironment::Staging,
        DeploymentEnvironment::Production,
    ] {
        assert!(matches!(
            refuse_trace_build_in_release(true, environment),
            Err(TelemetryError::TraceValidationInRelease { environment: refused }) if refused == environment
        ));
        assert!(refuse_trace_build_in_release(false, environment).is_ok());
    }
    for environment in [DeploymentEnvironment::Local, DeploymentEnvironment::Testing] {
        assert!(refuse_trace_build_in_release(true, environment).is_ok());
    }
}

#[test]
fn init_in_production_follows_the_build() {
    let identity = ServiceIdentity::new(
        "trace-refusal-test",
        ProcessKind::Worker,
        "1.0.0",
        "abc1234",
        DeploymentEnvironment::Production,
    );
    let result = TelemetryBuilder::new(identity).init();
    if TRACE_VALIDATION_BUILD {
        assert!(matches!(
            result,
            Err(TelemetryError::TraceValidationInRelease {
                environment: DeploymentEnvironment::Production
            })
        ));
    } else {
        assert!(matches!(
            result,
            Err(TelemetryError::MissingOtlpEndpoint { .. })
        ));
    }
}
