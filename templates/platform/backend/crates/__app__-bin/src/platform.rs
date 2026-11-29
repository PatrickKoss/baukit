use std::sync::Arc;

use axum::Router;
use baukit_suite::platform::{
    EitherHandler, EntitlementEventHandler, EntitlementSource, Entitlements,
    PostgresEntitlementCache, PostgresPlatformInbox,
};
use {{ context.app_crate }}_api::HubTicketSource;
use {{ context.app_crate }}_ports::PlatformEvents;
use {{ context.app_crate }}_postgres::ProductPlatformHandler;
use {{ context.app_crate }}_services::LoggingPlatformEvents;
use sqlx::PgPool;

use crate::ProductConfig;
{% if not context.worker %}
const RECEIPT_RETENTION_DAYS: i64 = 30;
const PURGE_BATCH: u32 = 1000;
{% endif %}
pub type ProductEntitlements<S = HubTicketSource> = Entitlements<PostgresEntitlementCache, S>;

pub struct PlatformServices<S = HubTicketSource> {
    pub router: Router,
    pub entitlements: ProductEntitlements<S>,
}

pub fn compose(
    pool: PgPool,
    config: &ProductConfig,
) -> Result<PlatformServices, Box<dyn std::error::Error>> {
    let source = if config.platform.standalone() {
        None
    } else {
        Some(Arc::new(HubTicketSource::new(
            &config.platform,
            &config.platform_hub,
        )?))
    };
    compose_with(pool, config, source, Arc::new(LoggingPlatformEvents))
}

/// Products supply their event port and may replace the ticket source with a refreshing credential adapter.
pub fn compose_with<S: EntitlementSource>(
    pool: PgPool,
    config: &ProductConfig,
    source: Option<Arc<S>>,
    events: Arc<dyn PlatformEvents>,
) -> Result<PlatformServices<S>, Box<dyn std::error::Error>> {
    let cache = Arc::new(PostgresEntitlementCache::new(pool.clone()));
    let inbox = Arc::new(PostgresPlatformInbox::new(pool));
    let entitlements = config.platform.entitlements(
        Arc::<PostgresEntitlementCache>::clone(&cache),
        source.clone(),
    )?;
    let product = ProductPlatformHandler(events);
    let handler = Arc::new(match source {
        Some(source) => EitherHandler::Left(EntitlementEventHandler::new(
            config.platform.product_id.clone(),
            cache,
            source,
            Arc::new(product),
        )),
        None => EitherHandler::Right(product),
    });
    let router = match config.platform.receiver(inbox, handler)? {
        Some(receiver) => baukit_suite::platform::router(receiver),
        None => Router::new(),
    };
    Ok(PlatformServices {
        router,
        entitlements,
    })
}{% if not context.worker %}

/// Daily scheduler hook. The cutoff keeps at least 30 days of delivery receipts.
pub async fn purge_receipts(pool: PgPool) -> Result<u64, baukit_suite::platform::PlatformError> {
    let inbox = PostgresPlatformInbox::new(pool);
    let cutoff =
        jiff::Timestamp::now() - jiff::SignedDuration::from_hours(24 * RECEIPT_RETENTION_DAYS);
    let mut total = 0;
    loop {
        let removed = inbox.purge_received_before(cutoff, PURGE_BATCH).await?;
        total += removed;
        if removed == 0 {
            return Ok(total);
        }
    }
}
{% else %}
{% endif -%}
