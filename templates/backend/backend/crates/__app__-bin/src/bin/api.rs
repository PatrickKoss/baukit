use std::{
    env,
    error::Error,
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};

{% if context.auth_enabled %}use baukit_auth::{AuthState, browser_session::PendingRotations};
{% endif %}use baukit_config::{BaukitConfig, CHECK_CONFIG_FLAG, Environment, SecretReloader};
use baukit_core::{clock::SystemClock, rng::OsSecretRng};
{% if context.auth_enabled %}use baukit_data_subject::consent::ConsentService;
{% endif %}{% if context.auth_enabled %}use baukit_jobs::{PostgresJobStore, WorkerConfig, WorkerRunner};
{% endif %}use baukit_ops::{PoolMetricsSampler, TrafficGate, spawn_pool_metrics_sampler};
use baukit_runtime::{
{% if context.auth_enabled %}    DrainBudget, ProcessKind, RestartPolicy, ServiceInfo, ShutdownOrder, ShutdownToken,
    TaskSupervisor, build_info, serve_listener_pair_with_shutdown_order,
{% else %}    DrainBudget, ProcessKind, ServiceInfo, ShutdownOrder, ShutdownToken, TaskSupervisor,
    build_info, serve_listener_pair_with_shutdown_order,
{% endif %}};
use baukit_telemetry::{Telemetry, TelemetryBuilder, tracing};

use sqlx::PgPool;
use tokio::net::TcpListener;

{% if context.auth_enabled %}use {{ context.app_crate }}_api::ApiState;
use {{ context.app_crate }}_api::ErasureApi;
{% endif %}use {{ context.app_crate }}_bin::ApiDependencies;
use {{ context.app_crate }}_bin::ComposedApi;
{% if context.auth_enabled %}use {{ context.app_crate }}_bin::DataKeys;
use {{ context.app_crate }}_bin::IDENTITY_PROVIDER_PROBE_INTERVAL;
use {{ context.app_crate }}_bin::IdentityDeletionHandler;
{% endif %}{% if not context.auth_enabled and not context.platform %}use {{ context.app_crate }}_bin::InMemoryItemRepository;
use {{ context.app_crate }}_bin::ItemStore;
{% endif %}use {{ context.app_crate }}_bin::ProductApiDependencies;
use {{ context.app_crate }}_bin::ProductConfig;
{% if context.auth_enabled %}use {{ context.app_crate }}_bin::audit_events;
use {{ context.app_crate }}_bin::auth_verifier;
{% endif %}use {{ context.app_crate }}_bin::compose_api;
use {{ context.app_crate }}_bin::config_loader;
use {{ context.app_crate }}_bin::connect_database;
{% if context.auth_enabled %}use {{ context.app_crate }}_bin::consent_store;
use {{ context.app_crate }}_bin::end_background_work;
{% endif %}{% if context.auth_enabled %}use {{ context.app_crate }}_bin::identity_erasure;
{% endif %}{% if context.worker %}use {{ context.app_crate }}_bin::job_trace;
{% endif %}{% if context.auth_enabled %}use {{ context.app_crate }}_bin::manage_url;
{% endif %}use {{ context.app_crate }}_bin::mount_log_level_route;
use {{ context.app_crate }}_bin::operations_router;
{% if context.platform and context.auth_enabled %}use {{ context.app_crate }}_bin::platform::product_erasure;
{% elif context.platform %}use {{ context.app_crate }}_bin::platform::spawn_erasure_reports;
{% endif %}{% if context.auth_enabled %}use {{ context.app_crate }}_bin::product_activity;
use {{ context.app_crate }}_bin::product_credentials;
use {{ context.app_crate }}_bin::product_pending_actions;
{% endif %}{% if context.auth_enabled and not context.platform %}use {{ context.app_crate }}_bin::profile_erasure;
{% endif %}{% if context.auth_enabled %}use {{ context.app_crate }}_bin::register_identity_provider_readiness;
{% endif %}use {{ context.app_crate }}_bin::spawn_secret_reload;
use {{ context.app_crate }}_bin::sync_trace;
use {{ context.app_crate }}_bin::{PROBE_READINESS_FLAG, probe_readiness};
use {{ context.app_crate }}_postgres::PostgresItemRepository;
{% if context.auth_enabled %}use {{ context.app_crate }}_postgres::PostgresUserRepository;
{% endif %}use {{ context.app_crate }}_services::ItemService;
{% if context.auth_enabled %}use {{ context.app_crate }}_services::UserService;
{% endif %}
const PRODUCT: &str = "{{ context.app_name }}";
const ENV_PREFIX: &str = "{{ context.app_env }}";
const POOL_METRICS_INTERVAL: Duration = Duration::from_secs(15);

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let environment = env::var(format!("{ENV_PREFIX}_ENVIRONMENT"))
        .ok()
        .map(|value| value.parse())
        .transpose()?
        .unwrap_or(Environment::Local);
    let (config, secrets) = config_loader(environment)?
        .requires_database()
{% if context.auth_enabled %}        .requires_redis()
{% endif %}        .load_reloadable()?;
    if env::args().any(|argument| argument == CHECK_CONFIG_FLAG) {
{% if context.auth_enabled %}        manage_url(&config)?;
{% endif %}        return Ok(config.unknown_keys.reject()?);
    }
    if env::args().any(|argument| argument == PROBE_READINESS_FLAG) {
        let ops = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), config.ops.port);
        return if probe_readiness(ops).await? {
            Ok(())
        } else {
            Err("not ready".into())
        };
    }
    run(config, secrets).await
}

async fn run(
    config: BaukitConfig<ProductConfig>,
    secrets: SecretReloader,
) -> Result<(), Box<dyn Error>> {
    let service_info =
        ServiceInfo::new(PRODUCT, ProcessKind::Api, build_info!(), config.environment);
    let telemetry = init_telemetry(&config, &service_info)?;
    service_info.log_startup(&config);
    let shutdown = ShutdownToken::with_budget(DrainBudget::new(
        config.shutdown.drain_timeout,
        config.http.request_timeout,
    )?);
    let mut tasks = TaskSupervisor::new(shutdown.clone());
    spawn_secret_reload(&mut tasks, secrets, &shutdown);
    let backend = Backend::connect(&config, &mut tasks, &shutdown).await?;
    let api = compose_api(&config, &backend.api){% if context.auth_enabled %}.await{% endif %}?;
    serve(
        &config,
        tasks,
        shutdown,
        &service_info,
        telemetry,
        backend,
        api,
    )
    .await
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

async fn connect_pool(
    config: &BaukitConfig<ProductConfig>,
    tasks: &mut TaskSupervisor,
    shutdown: &ShutdownToken,
) -> Result<Option<(PgPool, PoolMetricsSampler)>, Box<dyn Error>> {
    let Some(database) = &config.database else {
        return Ok(None);
    };
    let pool = connect_database(tasks, database, config.startup.budget, shutdown).await?;
    let pool_metrics = spawn_pool_metrics_sampler(pool.clone(), POOL_METRICS_INTERVAL)?;
    Ok(Some((pool, pool_metrics)))
}

struct Backend {
    api: ProductApiDependencies,
    pool_metrics: Option<PoolMetricsSampler>,
{% if context.auth_enabled %}    data_keys: DataKeys,
    erasure_runner: WorkerRunner<IdentityDeletionHandler>,
{% endif %}}

impl Backend {
{% if context.auth_enabled %}    async fn connect(
        config: &BaukitConfig<ProductConfig>,
        tasks: &mut TaskSupervisor,
        shutdown: &ShutdownToken,
    ) -> Result<Self, Box<dyn Error>> {
        let (pool, pool_metrics) = connect_pool(config, tasks, shutdown)
            .await?
            .ok_or("authenticated backend requires database configuration")?;
        let data_keys =
            DataKeys::start(pool.clone(), &config.product.data_keys, config.environment).await?;
        data_keys.spawn(tasks, shutdown);
        let (erasure_service, erasure_handler) = identity_erasure(
            pool.clone(),
            &config.product.auth,
            config.environment,
            data_keys.erasure_hashes(),
        )?;
        let erasure_runner = WorkerRunner::new(
            Arc::new(
                PostgresJobStore::new(pool.clone())
                    .retain_failed_kinds(&[baukit_erasure::IDENTITY_DELETE_JOB_TYPE]),
            ),
            Arc::new(erasure_handler),
            WorkerConfig {
                queue: "identity-erasure",
                concurrency: 1,
                ..WorkerConfig::default()
            },
        )?;
        let sync_trace = sync_trace("api")?;
{% if context.worker %}        let items = PostgresItemRepository::new(pool.clone())
            .with_job_trace(job_trace("api")?)
            .with_sync_trace(sync_trace.clone());
        let item_service = ItemService::new(Arc::new(items.clone()), SystemClock, OsSecretRng);
{% else %}        let items = PostgresItemRepository::new(pool.clone()).with_sync_trace(sync_trace.clone());
        let item_service = ItemService::new(Arc::new(items.clone()), SystemClock, OsSecretRng);
{% endif %}        let users = PostgresUserRepository::new(pool.clone(), erasure_service.store().clone());
        let credentials = product_credentials(&pool, &users)?;
        let verifier = auth_verifier(&config.product.auth, config.startup.budget).await?;
{% if context.platform %}        let product = product_erasure(pool.clone(), &config.product)?;
{% else %}        let product = profile_erasure(pool.clone())?;
{% endif %}        let api_state = ApiState {
            items: item_service.clone(),
            users: UserService::new(Arc::new(users)),
            auth: AuthState::from_shared(Arc::clone(&verifier)),
            erasure: ErasureApi {
                service: erasure_service,
                product: Arc::new(product.with_sync_trace(sync_trace)),
            },
            consent: ConsentService::new(
                consent_store(pool.clone())?,
                config.product.consent.policy()?,
            ),
            credentials,
            pending_actions: product_pending_actions(items, manage_url(config)?),
            activity: product_activity(&pool),
        };
        Ok(Self {
            api: ApiDependencies {
                pool,
                item_service,
                session_keys: data_keys.browser_sessions(),
                api_state,
{% if context.mcp %}                auth: Arc::clone(&verifier),
                verifier,
{% else %}                auth: verifier,
{% endif %}                rate_limit_store: None,
            },
            pool_metrics: Some(pool_metrics),
            data_keys,
            erasure_runner,
        })
    }
{% elif context.platform %}    async fn connect(
        config: &BaukitConfig<ProductConfig>,
        tasks: &mut TaskSupervisor,
        shutdown: &ShutdownToken,
    ) -> Result<Self, Box<dyn Error>> {
        let (pool, pool_metrics) = connect_pool(config, tasks, shutdown)
            .await?
            .ok_or("platform backend requires database configuration")?;
{% if context.worker %}        let items = PostgresItemRepository::new(pool.clone())
            .with_job_trace(job_trace("api")?)
            .with_sync_trace(sync_trace("api")?);
        let repository = Arc::new(items);
{% else %}        let repository =
            Arc::new(PostgresItemRepository::new(pool.clone()).with_sync_trace(sync_trace("api")?));
{% endif %}        Ok(Self {
            api: ApiDependencies {
                item_service: ItemService::new(repository, SystemClock, OsSecretRng),
                pool,
                rate_limit_store: None,
            },
            pool_metrics: Some(pool_metrics),
        })
    }
{% else %}    async fn connect(
        config: &BaukitConfig<ProductConfig>,
        tasks: &mut TaskSupervisor,
        shutdown: &ShutdownToken,
    ) -> Result<Self, Box<dyn Error>> {
{% if context.worker %}        let trace = job_trace("api")?;
{% endif %}        let (repository, pool_metrics) = match connect_pool(config, tasks, shutdown).await? {
            Some((pool, pool_metrics)) => (
                ItemStore::Postgres({% if context.worker %}
                    PostgresItemRepository::new(pool)
                        .with_sync_trace(sync_trace("api")?)
                        .with_job_trace(trace),
{% else %}
                    PostgresItemRepository::new(pool).with_sync_trace(sync_trace("api")?),
{% endif %}                ),
                Some(pool_metrics),
            ),
            None => {
                tracing::warn!(
                    message = "database is not configured; using the in-memory item adapter"
                );
                (ItemStore::InMemory(InMemoryItemRepository::new()), None)
            }
        };
        Ok(Self {
            api: ApiDependencies {
                item_service: ItemService::new(Arc::new(repository), SystemClock, OsSecretRng),
                rate_limit_store: None,
            },
            pool_metrics,
        })
    }
{% endif %}}

async fn serve(
    config: &BaukitConfig<ProductConfig>,
    {% if context.auth_enabled or context.platform %}mut {% endif %}tasks: TaskSupervisor,
    shutdown: ShutdownToken,
    service_info: &ServiceInfo,
    telemetry: Arc<Telemetry>,
    backend: Backend,
    api: ComposedApi,
) -> Result<(), Box<dyn Error>> {
    let traffic_gate = TrafficGate::new();
    shutdown.on_drain({
        let traffic_gate = traffic_gate.clone();
        move || traffic_gate.stop_accepting()
    });
{% if context.auth_enabled %}    let erasure = backend.api.api_state.erasure.service.clone();
    let audit = audit_events(backend.api.pool.clone())?;
{% endif %}{% if context.platform and not context.auth_enabled %}    spawn_erasure_reports(
        &mut tasks,
        backend.api.pool.clone(),
        &config.product,
        &shutdown,
    )?;
{% endif %}    let (operations, readiness) = operations_router(
        backend.api.item_service,
        service_info.telemetry_identity().clone(),
        telemetry.prometheus_handle().clone(),
        telemetry.exemplars().clone(),
        traffic_gate,
    )?;
    let operations = mount_log_level_route(
        operations,
        telemetry.log_level().clone(),
        config.ops.admin_token.as_ref(),
{% if context.auth_enabled %}        audit.clone(),
{% endif %}    )?;
{% if context.auth_enabled %}    let operations = backend
        .data_keys
        .mount_rotation(operations, &config.ops, audit)?;
    if config.environment == Environment::Local {
        drop((readiness, erasure));
    } else {
        register_identity_provider_readiness(
            &readiness,
            erasure,
            &mut tasks,
            &shutdown,
            IDENTITY_PROVIDER_PROBE_INTERVAL,
        )?;
    }
{% else %}    drop(readiness);
{% endif %}    let (api_listener, operations_listener) = bind_listeners(config).await?;
{% if context.auth_enabled %}    supervise_erasure(&mut tasks, &shutdown, backend.erasure_runner);
{% endif %}    let signal_task = shutdown.spawn_signal_listener();
    let result = serve_listener_pair_with_shutdown_order(
        api_listener,
        api.router,
        operations_listener,
        operations,
        shutdown.clone(),
        ShutdownOrder::OpsOutlivesApi,
    )
    .await;
    shutdown.trigger();
    if !signal_task.is_finished() {
        signal_task.abort();
    }
    let _signal_result = signal_task.await;
{% if context.auth_enabled %}    let stored = api.pending_rotations.map(PendingRotations::stored);
    end_background_work(&shutdown, tasks, stored).await?;
{% else %}    shutdown.run_during_drain(tasks.join()).await??;
{% endif %}    if let Some(pool_metrics) = backend.pool_metrics {
        pool_metrics.shutdown().await;
    }
    shutdown
        .run_flush(async move { tokio::task::spawn_blocking(move || telemetry.shutdown()).await })
        .await???;
    result?;
    Ok(())
}
{% if context.auth_enabled %}
fn supervise_erasure(
    tasks: &mut TaskSupervisor,
    shutdown: &ShutdownToken,
    runner: WorkerRunner<IdentityDeletionHandler>,
) {
    let shutdown = shutdown.child_token();
    tasks.spawn(
        "identity-erasure-runner",
        RestartPolicy::FailProcess,
        move || {
            let (runner, shutdown) = (runner.clone(), shutdown.clone());
            async move {
                if let Err(error) = runner.run(shutdown).await {
                    tracing::error!(%error, message = "identity erasure runner failed");
                }
            }
        },
    );
}
{% endif %}
async fn bind_listeners(
    config: &BaukitConfig<ProductConfig>,
) -> Result<(TcpListener, TcpListener), std::io::Error> {
    let api_listener =
        TcpListener::bind(SocketAddr::new(config.http.bind_address, config.http.port)).await?;
    let operations_listener =
        TcpListener::bind(SocketAddr::new(config.ops.bind_address, config.ops.port)).await?;
    tracing::info!(
        message = "service started",
        api_address = %api_listener.local_addr()?,
        operations_address = %operations_listener.local_addr()?,
    );
    Ok((api_listener, operations_listener))
}
