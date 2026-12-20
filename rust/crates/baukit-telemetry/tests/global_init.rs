use baukit_telemetry::{
    DB_POOL_ACQUIRE_DURATION_BUCKETS, DeploymentEnvironment, HTTP_DURATION_BUCKETS, LogFormat,
    ProcessKind, ServiceIdentity, TelemetryBuilder, TelemetryError, WORKER_DURATION_BUCKETS,
    metrics,
};

const CHILD_PROCESS: &str = "BAUKIT_TEST_GLOBAL_INIT_CHILD";

fn identity() -> ServiceIdentity {
    ServiceIdentity::new(
        "fitness-tracker",
        ProcessKind::Api,
        "1.4.2",
        "a1b2c3d",
        DeploymentEnvironment::Local,
    )
}

#[test]
fn process_global_init_build_info_idempotence_and_shutdown() {
    if std::env::var_os(CHILD_PROCESS).is_none() {
        let status = std::process::Command::new(
            std::env::current_exe().expect("current test executable should be available"),
        )
        .env(CHILD_PROCESS, "1")
        .args([
            "--exact",
            "global_init::process_global_init_build_info_idempotence_and_shutdown",
            "--nocapture",
        ])
        .status()
        .expect("global-init child test should start");
        assert!(status.success(), "global-init child test failed");
        return;
    }

    let telemetry = TelemetryBuilder::new(identity())
        .log_format(LogFormat::Json)
        .init()
        .expect("first initialization should succeed");

    let rendered = telemetry.prometheus_handle().render();
    assert!(rendered.contains("# TYPE build_info gauge"), "{rendered}");
    assert!(rendered.contains("commit=\"a1b2c3d\""), "{rendered}");
    assert!(rendered.contains("rust_version=\""), "{rendered}");
    assert!(rendered.contains("version=\"1.4.2\""), "{rendered}");
    assert!(rendered.contains("} 1"), "{rendered}");

    assert!(
        rendered.contains("# TYPE process_start_time_seconds gauge"),
        "{rendered}"
    );
    if cfg!(target_os = "linux") {
        assert!(
            rendered.contains("# TYPE process_resident_memory_bytes gauge"),
            "{rendered}"
        );
    }

    metrics::histogram!("http_request_duration_seconds").record(0.003);
    let rendered = telemetry.prometheus_handle().render();
    for bucket in HTTP_DURATION_BUCKETS {
        assert!(
            rendered.contains(&format!("le=\"{bucket}\"")),
            "missing spec bucket le=\"{bucket}\" in:\n{rendered}"
        );
    }

    metrics::histogram!("db_pool_acquire_duration_seconds").record(0.003);
    let rendered = telemetry.prometheus_handle().render();
    assert!(
        rendered.contains("# TYPE db_pool_acquire_duration_seconds histogram"),
        "{rendered}"
    );
    for bucket in DB_POOL_ACQUIRE_DURATION_BUCKETS {
        assert!(
            rendered.contains(&format!(
                "db_pool_acquire_duration_seconds_bucket{{le=\"{bucket}\"}}"
            )),
            "missing database acquisition bucket le=\"{bucket}\" in:\n{rendered}"
        );
    }

    metrics::histogram!("worker_job_duration_seconds", "job" => "sync").record(0.003);
    let rendered = telemetry.prometheus_handle().render();
    for bucket in WORKER_DURATION_BUCKETS {
        assert!(
            rendered.contains(&format!("le=\"{bucket}\"")),
            "missing worker bucket le=\"{bucket}\" in:\n{rendered}"
        );
    }

    assert!(matches!(
        TelemetryBuilder::new(identity()).init(),
        Err(TelemetryError::AlreadyInitialized)
    ));

    telemetry
        .shutdown()
        .expect("no-exporter shutdown should succeed");
    telemetry
        .shutdown()
        .expect("repeated shutdown should be a no-op");
}
