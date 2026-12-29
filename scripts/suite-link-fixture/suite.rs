//! Suite linking for the trace-e2e scenario `suite-link`. `scripts/suite_link_e2e.py overlay`
//! copies it into a generated platform product.
use std::{error::Error, sync::Arc};

use axum::{
    Router,
    extract::{Request, State},
    middleware::{Next, from_fn_with_state},
    response::{IntoResponse as _, Response},
};
use baukit_auth::Principal;
use baukit_config::{LiveSecret, Secret};
use baukit_credential_vault::managed::{
    KeyChange, KeyChangeLog, KeyRotation, ManagedKeyError, ManagedKeys, PassTime,
    PostgresKeyRingStore, RingName, RootKey, RotationSchedule,
};
use baukit_erasure::{PostgresErasureStore, WriteFence, with_write_fence};
use baukit_http::ApiError;
use baukit_ratelimit::InMemoryRateLimitStore;
use baukit_suite::{
    adapters::postgres::SuiteSecretRows,
    compose::{PostgresSuite, SuiteSettings},
    config::SuiteConfig,
    domain::SuiteEvent,
    ports::{SuiteReplaySource, SuiteStoreError},
    services::{SuiteLinkTrace, SuiteUser},
};
use serde::Deserialize;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::adapters::suite_identity::{Identities, user_id_for_subject};

const PEERS: &str = include_str!("../../fixtures/suite-events/v1/peers.json");
const CATALOG: &str = include_str!("../../fixtures/suite-events/v1/catalog.json");
const SETTINGS_ENV: &str = "SUITE_LINK_SETTINGS";

#[derive(Deserialize)]
struct LinkSettings {
    app_id: String,
    root_key: String,
    suite: SuiteConfig,
}

struct Unlogged;

impl<Step: Send> KeyChangeLog<Step> for Unlogged {
    async fn record(&self, _: &mut Step, _: &KeyChange) -> Result<(), ManagedKeyError> {
        Ok(())
    }
}

/// The suite ring with its first key. A scenario ends long before a rotation is due.
async fn data_keys(
    pool: &PgPool,
    root_key: String,
) -> Result<ManagedKeys<PostgresKeyRingStore>, ManagedKeyError> {
    let keys = ManagedKeys::new(
        PostgresKeyRingStore::new(pool.clone()),
        RingName::new("suite")?,
        RootKey::new(LiveSecret::fixed(Secret::new(root_key))),
    );
    let schedule = RotationSchedule::default();
    KeyRotation::new(keys.clone(), SuiteSecretRows, Unlogged, schedule)?
        .start(PassTime::StoreClock)
        .await?;
    Ok(keys)
}

struct NoHistory;

impl SuiteReplaySource for NoHistory {
    async fn replay_since(
        &self,
        _: &mut PgConnection,
        _: Uuid,
        _: jiff::civil::Date,
    ) -> Result<Vec<SuiteEvent>, SuiteStoreError> {
        Ok(Vec::new())
    }
}

/// Turns the verified `Principal` into the `SuiteUser` the suite routes read, and opens the write
/// fence of its account. Peer calls carry no bearer token and pass through.
async fn suite_user(
    State(erasures): State<PostgresErasureStore>,
    mut request: Request,
    next: Next,
) -> Response {
    let Some(principal) = request.extensions().get::<Principal>() else {
        return next.run(request).await;
    };
    let user = user_id_for_subject(erasures.pool(), principal.subject()).await;
    let Ok(Some(id)) = user else {
        return ApiError::unauthenticated().into_response();
    };
    let (subject, login) = (principal.subject(), principal.authenticated_at());
    let fence = WriteFence::new(erasures.clone(), subject, login);
    request.extensions_mut().insert(SuiteUser {
        id,
        suite_subject: None,
        display_name: None,
    });
    with_write_fence(fence, next.run(request)).await
}

/// The suite routes. Merge them into the router that `protect_routes` authenticates and limits.
///
/// # Errors
///
/// Returns an error when `SUITE_LINK_SETTINGS` is missing or invalid, or when the database has no
/// data key tables.
pub async fn router(erasures: &PostgresErasureStore) -> Result<Router, Box<dyn Error>> {
    let pool = erasures.pool();
    let settings: LinkSettings = serde_json::from_str(&std::env::var(SETTINGS_ENV)?)?;
    let keys = data_keys(pool, settings.root_key).await?;
    let config = &settings.suite;
    let settings = SuiteSettings::new(&settings.app_id, PEERS, CATALOG, config, Some(keys))?;
    let limiter = Arc::new(InMemoryRateLimitStore::default());
    let suite = PostgresSuite::builder(pool.clone(), settings, limiter)
        .identity(Arc::new(Identities(pool.clone())))
        .replay(Arc::new(NoHistory))
        .link_trace(SuiteLinkTrace::from_env(&crate::trace_process("api"))?)
        .build()?;
    Ok(suite
        .router(suite.api())
        .layer(from_fn_with_state(erasures.clone(), suite_user)))
}
