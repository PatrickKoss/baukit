#![cfg(feature = "sqlx-postgres")]
use std::{error::Error, time::Duration};

use baukit_ops::{OpsRouter, ReadinessError, ReadinessRegistry};
use baukit_telemetry::{DeploymentEnvironment, ProcessKind, ServiceIdentity};
use baukit_test::{
    DependencyReadinessCase, DependencyReadinessError, PostgresTestOptions,
    check_dependency_readiness,
};
use sqlx::{PgPool, postgres::PgPoolOptions};

const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(1);
const BUDGET: Duration = Duration::from_secs(5);

fn ops_router(pool: Option<PgPool>) -> Result<axum::Router, Box<dyn Error>> {
    let readiness = ReadinessRegistry::new();
    readiness.register_fn_default("postgres", move || {
        let pool = pool.clone();
        async move {
            let Some(pool) = pool else {
                return Ok(());
            };
            sqlx::query("SELECT 1")
                .execute(&pool)
                .await
                .map(drop)
                .map_err(|_| ReadinessError::new("postgres is unavailable"))
        }
    })?;
    let recorder = metrics_exporter_prometheus::PrometheusBuilder::new().build_recorder();
    let identity = ServiceIdentity::new(
        "test-product",
        ProcessKind::Api,
        "1.0.0",
        "abc123",
        DeploymentEnvironment::Local,
    );
    Ok(OpsRouter::new(identity, recorder.handle())
        .with_readiness(readiness)
        .into_router())
}

#[tokio::test]
#[ignore = "requires Docker"]
async fn stopping_postgres_fails_the_named_check_and_recovers() -> Result<(), Box<dyn Error>> {
    let postgres = PostgresTestOptions::new()
        .with_stable_host_port()
        .start()
        .await?;
    let pool = PgPoolOptions::new()
        .min_connections(0)
        .acquire_timeout(ACQUIRE_TIMEOUT)
        .connect(postgres.connection_url())
        .await?;
    let ops = ops_router(Some(pool))?;
    check_dependency_readiness(
        &ops,
        &DependencyReadinessCase::new("postgres"),
        &postgres.fault()?,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker"]
async fn a_check_that_does_not_reach_postgres_is_caught() -> Result<(), Box<dyn Error>> {
    let postgres = PostgresTestOptions::new()
        .with_stable_host_port()
        .start()
        .await?;
    let ops = ops_router(None)?;
    let result = check_dependency_readiness(
        &ops,
        &DependencyReadinessCase::new("postgres").budget(BUDGET),
        &postgres.fault()?,
    )
    .await;
    assert!(
        matches!(result, Err(DependencyReadinessError::StillPassing { .. })),
        "{result:?}"
    );
    Ok(())
}
