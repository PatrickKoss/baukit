use std::{env, error::Error, io, net::SocketAddr, sync::Arc, time::Duration};

use baukit_config::{BaukitConfig, CHECK_CONFIG_FLAG, DatabaseConfig, Environment, SecretReloader};
use baukit_jobs::{JobHandler, JobTrace, PostgresJobStore, WorkerRunner};
use baukit_ops::{TrafficGate, spawn_pool_metrics_sampler};
use baukit_runtime::{
    ListenerKind, ProcessKind, RestartPolicy, ServiceInfo, ShutdownToken, TaskSupervisor,
    build_info, serve_listener,
};
use baukit_telemetry::{Telemetry, TelemetryBuilder, tracing};
use sqlx::PgPool;
use tokio::net::TcpListener;

{% if context.auth_enabled %}use {{ context.app_crate }}_bin::DataKeys;
{% endif %}use {{ context.app_crate }}_bin::ProductConfig;
{% if context.auth_enabled %}use {{ context.app_crate }}_bin::audit_events;
{% endif %}use {{ context.app_crate }}_bin::config_loader;
use {{ context.app_crate }}_bin::connect_database;
use {{ context.app_crate }}_bin::job_trace;
use {{ context.app_crate }}_bin::mount_log_level_route;
use {{ context.app_crate }}_bin::mount_requeue_route;
use {{ context.app_crate }}_bin::spawn_secret_reload;
use {{ context.app_crate }}_bin::worker_drain_budget;
use {{ context.app_crate }}_bin::worker_operations_router;
{% if context.platform or context.auth_enabled %}use {{ context.app_crate }}_worker::retention::RetentionJobHandler;
{% else %}use {{ context.app_crate }}_worker::DemoJobHandler;
{% endif %}
{% if context.platform or context.auth_enabled %}type AppWorkerRunner = WorkerRunner<RetentionJobHandler>;
{% else %}type AppWorkerRunner = WorkerRunner<DemoJobHandler>;
{% endif %}
const PRODUCT: &str = "{{ context.app_name }}";
const POOL_METRICS_INTERVAL: Duration = Duration::from_secs(15);

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let environment = env::var("{{ context.app_env }}_ENVIRONMENT")
        .ok()
        .map(|value| value.parse())
        .transpose()?
        .unwrap_or(Environment::Local);
    let (config, secrets) = config_loader(environment)?
        .requires_database()
        .load_reloadable()?;
    if env::args().any(|argument| argument == CHECK_CONFIG_FLAG) {
        return Ok(config.unknown_keys.reject()?);
    }
    run(config, secrets).await
}

async fn run(
    config: BaukitConfig<ProductConfig>,
    secrets: SecretReloader,
) -> Result<(), Box<dyn Error>> {
    let database = config.database.as_ref().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "the durable worker requires database configuration",
        )
    })?;
    let service_info = ServiceInfo::new(
        PRODUCT,
        ProcessKind::Worker,
        build_info!(),
        config.environment,
    );
    let telemetry = init_telemetry(&config, &service_info)?;
    service_info.log_startup(&config);

    let shutdown = ShutdownToken::with_budget(worker_drain_budget(
        config.shutdown.drain_timeout,
        &config.product.worker.worker_config(),
    )?);
    let mut tasks = TaskSupervisor::new(shutdown.clone());
    spawn_secret_reload(&mut tasks, secrets, &shutdown);
    let pool = open_pool(&config, database, &mut tasks, &shutdown).await?;
    let pool_metrics = spawn_pool_metrics_sampler(pool.clone(), POOL_METRICS_INTERVAL)?;
{% if context.auth_enabled %}    let data_keys =
        DataKeys::start(pool.clone(), &config.product.data_keys, config.environment).await?;
    data_keys.spawn(&mut tasks, &shutdown);
{% endif %}    let trace = job_trace("worker")?;
    let (runner, job_types) = build_runner(&config, &pool, &trace){% if context.platform or context.auth_enabled %}.await{% endif %}?;

    let traffic_gate = TrafficGate::new();
    shutdown.on_drain({
        let traffic_gate = traffic_gate.clone();
        move || traffic_gate.stop_accepting()
    });
    let (operations, _readiness) = worker_operations_router(
        runner.clone(),
        service_info.telemetry_identity().clone(),
        telemetry.prometheus_handle().clone(),
        telemetry.exemplars().clone(),
        traffic_gate,
    )?;
    let operations = mount_requeue_route(
        operations,
        Arc::new(job_store(&pool, &trace)),
        job_types,
        config.product.worker.admin_token.as_ref(),
    )?;
{% if context.auth_enabled %}    let audit = audit_events(pool.clone())?;
{% endif %}    let operations = mount_log_level_route(
        operations,
        telemetry.log_level().clone(),
        config.ops.admin_token.as_ref(),
{% if context.auth_enabled %}        audit.clone(),
{% endif %}    )?;
{% if context.auth_enabled %}    let operations = data_keys.mount_rotation(operations, &config.ops, audit)?;
{% endif %}    let listener =
        TcpListener::bind(SocketAddr::new(config.ops.bind_address, config.ops.port)).await?;
    tracing::info!(
        listener = ListenerKind::Operations.as_str(),
        address = %listener.local_addr()?,
        "listener started"
    );

    let signal_task = shutdown.spawn_signal_listener();
    let server_result = supervise(&shutdown, tasks, runner, listener, operations).await?;
    if !signal_task.is_finished() {
        signal_task.abort();
    }
    let _signal_result = signal_task.await;
    pool.close().await;
    pool_metrics.shutdown().await;
    shutdown
        .run_flush(async move { tokio::task::spawn_blocking(move || telemetry.shutdown()).await })
        .await???;
    server_result?;
    Ok(())
}

async fn open_pool(
    config: &BaukitConfig<ProductConfig>,
    database: &DatabaseConfig,
    tasks: &mut TaskSupervisor,
    shutdown: &ShutdownToken,
) -> Result<PgPool, Box<dyn Error>> {
    let job_timeout = Duration::from_secs(config.product.worker.job_timeout_seconds);
    let mut database = database.clone();
    database.statement_timeout = job_timeout;
    Ok(connect_database(tasks, &database, config.startup.budget, shutdown).await?)
}

fn init_telemetry(
    config: &BaukitConfig<ProductConfig>,
    service_info: &ServiceInfo,
) -> Result<Arc<Telemetry>, Box<dyn Error>> {
    let mut builder = TelemetryBuilder::new(service_info.telemetry_identity().clone())
        .sampling_ratio(config.telemetry.trace_sampling_ratio)
        .log_format(config.telemetry.log_format);
    if let Some(endpoint) = &config.telemetry.otlp_endpoint {
        builder = builder.otlp_endpoint(endpoint);
    }
    Ok(Arc::new(builder.init()?))
}

{% if context.platform or context.auth_enabled %}async {% endif %}fn build_runner(
    config: &BaukitConfig<ProductConfig>,
    pool: &PgPool,
    trace: &JobTrace,
) -> Result<(AppWorkerRunner, &'static [&'static str]), Box<dyn Error>> {
{% if context.platform or context.auth_enabled %}    let handler = Arc::new(RetentionJobHandler::new(
        pool.clone(),
        job_store(pool, trace),
    )?);
    handler.enqueue_initial(jiff::Timestamp::now()).await?;
    let recurring = handler.recurring();
{% if context.auth_enabled %}    let audit_recurring = handler.audit_recurring();
{% endif %}{% else %}    let handler = Arc::new(DemoJobHandler::new());
{% endif %}    let job_types = handler.job_types();
    let runner = WorkerRunner::new(
        Arc::new(job_store(pool, trace)),
        handler,
        config.product.worker.worker_config(),
    )?{% if context.platform or context.auth_enabled %}
    .with_recurring(recurring)?{% endif %}{% if context.auth_enabled %}
    .with_recurring(audit_recurring)?{% endif %};
    Ok((runner, job_types))
}

fn job_store(pool: &PgPool, trace: &JobTrace) -> PostgresJobStore {
{% if context.auth_enabled %}    PostgresJobStore::new(pool.clone())
        .with_trace(trace)
        .retain_failed_kinds(&[baukit_erasure::IDENTITY_DELETE_JOB_TYPE])
{% else %}    PostgresJobStore::new(pool.clone()).with_trace(trace)
{% endif %}}

async fn supervise(
    shutdown: &ShutdownToken,
    mut tasks: TaskSupervisor,
    runner: AppWorkerRunner,
    listener: TcpListener,
    operations: axum::Router,
) -> Result<std::io::Result<()>, Box<dyn Error>> {
    let worker_shutdown = shutdown.child_token();
    tasks.spawn(
        "durable-job-runner",
        RestartPolicy::FailProcess,
        move || {
            let runner = runner.clone();
            let worker_shutdown = worker_shutdown.clone();
            async move {
                if let Err(error) = runner.run(worker_shutdown).await {
                    tracing::error!(%error, message = "durable worker runner failed");
                }
            }
        },
    );
    let server_result = serve_listener(
        ListenerKind::Operations,
        listener,
        operations,
        &shutdown.child_token(),
    )
    .await;
    tracing::info!(
        listener = ListenerKind::Operations.as_str(),
        outcome = if server_result.is_ok() {
            "drained"
        } else {
            "failed"
        },
        "listener drain finished"
    );
    shutdown.trigger();
    tasks.join().await?;
    Ok(server_result)
}
