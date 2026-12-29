//! An item write needs the scope that `account_layers` opens around each request.

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use baukit_core::{clock::SystemClock, rng::OsSecretRng};
use serde_json::json;

use crate::support::{
    sessions,
    world::{OWNER, TestResult, World},
};

use {{ context.app_crate }}_ports::RepositoryError;
use {{ context.app_crate }}_postgres::PostgresItemRepository;
use {{ context.app_crate }}_services::{ItemService, ServiceError};

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_item_write_outside_the_account_scope_stores_nothing() -> TestResult {
    let world = World::start().await?;
    let repository = Arc::new(PostgresItemRepository::new(world.pool.clone()));
    let items = ItemService::new(repository, SystemClock, OsSecretRng);

    let refused = items
        .create(&sessions::caller(), OWNER, "unscoped".to_owned())
        .await;
    assert!(
        matches!(
            refused,
            Err(ServiceError::Repository(RepositoryError::NoWriteFence))
        ),
        "{refused:?}"
    );
    assert_eq!(world.count("items").await?, 0);

    let body = json!({ "name": "scoped" });
    let session = world.session(OWNER)?;
    let created = world.send(&session, Method::POST, "/items", body).await?;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    assert_eq!(world.count("items").await?, 1);
    Ok(())
}
