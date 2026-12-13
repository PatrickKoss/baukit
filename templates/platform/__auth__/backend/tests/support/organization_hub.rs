use std::{
    collections::HashMap,
    error::Error,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::get,
};
use baukit_config::{LiveSecret, Secret};
use serde_json::{Value, json};
use uuid::Uuid;

use {{ context.app_crate }}_bin::ProductConfig;

pub const ORGANIZATION: Uuid = Uuid::from_u128(7);
pub const RECEIVER_SECRET: &str = "fixture-receiver-secret";

/// The hub's membership list, served over HTTP, with the number of reads it answered.
#[derive(Clone, Default)]
pub struct Hub {
    roles: Arc<Mutex<HashMap<String, &'static str>>>,
    pub reads: Arc<AtomicUsize>,
}

impl Hub {
    pub fn set(&self, subject: &str, role: Option<&'static str>) -> Result<(), Box<dyn Error>> {
        let mut roles = self.roles.lock().map_err(|_| "hub roles lock poisoned")?;
        match role {
            Some(role) => roles.insert(subject.to_owned(), role),
            None => roles.remove(subject),
        };
        Ok(())
    }

    pub async fn serve(&self) -> Result<String, Box<dyn Error>> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let app = Router::new()
            .route(
                "/platform/v1/accounts/{subject}/organizations",
                get(organizations),
            )
            .with_state(self.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        Ok(base)
    }
}

async fn organizations(
    State(hub): State<Hub>,
    Path(subject): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    hub.reads.fetch_add(1, Ordering::SeqCst);
    let roles = hub
        .roles
        .lock()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let items: Vec<Value> = roles
        .get(&subject)
        .map(|role| json!({"organizationId": ORGANIZATION, "accountRole": role}))
        .into_iter()
        .collect();
    Ok(Json(json!({"items": items, "nextCursor": null})))
}

/// Hub mode settings of a product whose hub is `base`.
pub fn settings(base: &str) -> ProductConfig {
    let mut config = ProductConfig::default();
    config.platform.hub_issuer = Some(base.into());
    config.platform.jwks_url = Some(format!("{base}/keys"));
    config.platform.product_id = "{{ context.app_crate }}".into();
    config.platform.source_app = "identity_hub".into();
    config.platform.receiver_secret = Some(LiveSecret::fixed(Secret::new(RECEIVER_SECRET.into())));
    config.platform_hub.ticket_url = Some(format!("{base}/tickets"));
    config.platform_hub.api_url = Some(base.into());
    config.platform_hub.identity_domain = Some("suite".into());
    config.platform_hub.service_token = Some(LiveSecret::fixed(Secret::new(
        "fixture-service-token".into(),
    )));
    config.platform_hub.allow_local_http = true;
    config
}
