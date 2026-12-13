#![cfg(feature = "hub-stand-in")]

use std::{error::Error, fs, path::Path, sync::Arc};

use axum::{Router, http::StatusCode};
use baukit_config::{
    ConfigLoader, Environment, PollOutcome, SecretReloader, Validate, ValidationErrors,
};
use baukit_suite::platform::{
    EventContext, InMemoryPlatformInbox, PlatformConfig, PlatformError, PlatformEvent,
    PlatformEventHandler, Unprepared, hub_stand_in::SignedDelivery, router,
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tower::ServiceExt as _;

const SECRET: &str = "SHOP__PLATFORM__RECEIVER_SECRET";
const PREVIOUS: &str = "SHOP__PLATFORM__PREVIOUS_RECEIVER_SECRET";

#[derive(Deserialize, Serialize)]
struct Product {
    platform: PlatformConfig,
}

impl Default for Product {
    fn default() -> Self {
        Self {
            platform: PlatformConfig {
                hub_issuer: Some("https://hub.example".into()),
                jwks_url: Some("https://hub.example/jwks".into()),
                product_id: "shop".into(),
                source_app: "hub".into(),
                ..PlatformConfig::default()
            },
        }
    }
}

impl Validate for Product {
    fn validate(&self) -> Result<(), ValidationErrors> {
        self.platform.validate()
    }
}

struct Acknowledge;

impl PlatformEventHandler for Acknowledge {
    type Prepared = Unprepared;

    async fn handle(
        &self,
        _: &PlatformEvent,
        _: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        Ok(())
    }
}

fn write_secrets(directory: &Path, current: &str, previous: &str) -> std::io::Result<()> {
    fs::write(directory.join(SECRET), current)?;
    fs::write(directory.join(PREVIOUS), previous)
}

fn receiver(directory: &Path) -> Result<(Router, SecretReloader), Box<dyn Error>> {
    let (config, reloader) = ConfigLoader::new("shop", Environment::Local)?
        .without_local_file()
        .without_dotenv()
        .secrets_dir(directory)
        .load_reloadable::<Product>()?;
    let receiver = config
        .product
        .platform
        .receiver(
            Arc::new(InMemoryPlatformInbox::default()),
            Arc::new(Acknowledge),
        )?
        .ok_or("no receiver in hub mode")?;
    Ok((router(receiver), reloader))
}

async fn deliver(app: &Router, secret: &str) -> Result<StatusCode, Box<dyn Error>> {
    let body = json!({
        "eventId": "event-1",
        "type": "hub.unknown.changed",
        "occurredAt": "2026-10-18T10:00:00Z",
        "sourceApp": "hub",
        "userId": "suite|person-1",
        "schemaVersion": 1,
        "payload": {},
    })
    .to_string();
    let request = SignedDelivery {
        source: "hub",
        delivery_id: "delivery-1",
        timestamp: Timestamp::now().as_second(),
        body: &body,
        tracestate: None,
    }
    .request(secret.as_bytes())?;
    Ok(app.clone().oneshot(request).await?.status())
}

#[tokio::test]
async fn a_rotation_moves_the_receiver_to_the_new_pair_without_a_restart()
-> Result<(), Box<dyn Error>> {
    let secrets = tempfile::tempdir()?;
    write_secrets(secrets.path(), "old", "old")?;
    let (app, reloader) = receiver(secrets.path())?;
    assert_eq!(deliver(&app, "old").await?, StatusCode::NO_CONTENT);
    assert_eq!(deliver(&app, "new").await?, StatusCode::UNAUTHORIZED);

    write_secrets(secrets.path(), "new", "old")?;
    assert!(matches!(reloader.poll(), PollOutcome::Changed(_)));
    for secret in ["old", "new"] {
        assert_eq!(deliver(&app, secret).await?, StatusCode::NO_CONTENT);
    }

    write_secrets(secrets.path(), "new", "new")?;
    assert!(matches!(reloader.poll(), PollOutcome::Changed(_)));
    assert_eq!(deliver(&app, "new").await?, StatusCode::NO_CONTENT);
    assert_eq!(deliver(&app, "old").await?, StatusCode::UNAUTHORIZED);
    Ok(())
}
