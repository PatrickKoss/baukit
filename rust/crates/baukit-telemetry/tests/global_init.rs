use baukit_telemetry::{
    DB_POOL_ACQUIRE_DURATION_BUCKETS, DeploymentEnvironment, HTTP_DURATION_BUCKETS, LogFormat,
    ProcessKind, ServiceIdentity, Telemetry, TelemetryBuilder, TelemetryError,
    WORKER_DURATION_BUCKETS, metrics,
};

const CHECKOUT_DURATION: &str = "shop_checkout_duration_seconds";
const MCP_HISTOGRAMS: [&str; 3] = [
    "mcp_request_duration_seconds",
    "mcp_authentication_policy_duration_seconds",
    "mcp_tool_duration_seconds",
];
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

fn assert_product_and_mcp_histograms(telemetry: &Telemetry) {
    metrics::histogram!(CHECKOUT_DURATION, "step" => "pay").record(0.7);
    metrics::histogram!("shop_basket_items").record(3.0);
    for mcp_histogram in MCP_HISTOGRAMS {
        metrics::histogram!(mcp_histogram).record(0.7);
    }
    let rendered = telemetry.prometheus_handle().render();
    for line in [
        "# TYPE shop_checkout_duration_seconds histogram",
        "shop_checkout_duration_seconds_bucket{step=\"pay\",le=\"0.5\"} 0",
        "shop_checkout_duration_seconds_bucket{step=\"pay\",le=\"2\"} 1",
        "shop_checkout_duration_seconds_bucket{step=\"pay\",le=\"+Inf\"} 1",
        "# TYPE shop_basket_items summary",
        "shop_basket_items{quantile=\"0.5\"}",
    ] {
        assert!(rendered.contains(line), "missing `{line}` in:\n{rendered}");
    }
    for mcp_histogram in MCP_HISTOGRAMS {
        assert!(
            rendered.contains(&format!("{mcp_histogram}_bucket{{le=\"1\"}} 1")),
            "{mcp_histogram} has no buckets in:\n{rendered}"
        );
    }

    let openmetrics = telemetry.exemplars().render_openmetrics(&rendered);
    assert!(
        openmetrics.contains("shop_checkout_duration_seconds_bucket{step=\"pay\",le=\"2\"} 1"),
        "{openmetrics}"
    );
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
        .histogram_buckets(CHECKOUT_DURATION, &[0.5, 2.0])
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

    assert_product_and_mcp_histograms(&telemetry);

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
