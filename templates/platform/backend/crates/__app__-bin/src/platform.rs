use std::sync::Arc;

use axum::Router;
{% if context.auth_enabled %}use baukit_erasure::PostgresErasureStore;
{% else %}use baukit_runtime::{LoopSpec, RestartPolicy, ShutdownToken, TaskSupervisor, supervised_loop};
{% endif %}use baukit_suite::platform::{
    EitherHandler, EntitlementEventHandler, EntitlementSource, Entitlements,
    PostgresEntitlementCache, PostgresPlatformInbox,
};
{% if context.auth_enabled %}use baukit_suite::platform::{MembershipEvictionHandler, MembershipTrace};
{% endif %}use sqlx::PgPool;

{% if not context.auth_enabled %}use {{ context.app_crate }}_api::HubErasureCompletions;
{% endif %}use {{ context.app_crate }}_api::HubTicketSource;
{% if context.auth_enabled %}use {{ context.app_crate }}_api::OrganizationApi;
use {{ context.app_crate }}_api::organization_membership_router;
use {{ context.app_crate }}_api::organization_plan;
{% endif %}{% if not context.auth_enabled %}use {{ context.app_crate }}_ports::ErasureCompletions;
{% endif %}use {{ context.app_crate }}_ports::PlatformEvents;
{% if context.auth_enabled %}use {{ context.app_crate }}_postgres::PostgresProfileErasure;
{% else %}use {{ context.app_crate }}_postgres::ErasedSubjectFilter;
use {{ context.app_crate }}_postgres::PostgresPlatformErasures;
{% endif %}use {{ context.app_crate }}_postgres::ProductPlatformHandler;
use {{ context.app_crate }}_services::LoggingPlatformEvents;

use crate::ProductConfig;
{% if not context.auth_enabled %}
const ERASURE_REPORTS: &str = "platform_erasure_reports";
const ERASURE_REPORT_BATCH: u32 = 100;
/// Erased-subject fences outlive the receipt replay window.
const ERASURE_FENCE_DAYS: i64 = 30;
const ERASURE_FENCE_PURGE_BATCH: u32 = 1000;
const ERASURE_REPORT_RESTARTS: usize = 3;
pub const ERASURE_REPORT_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);
{% endif %}
pub type ProductEntitlements<S = HubTicketSource> = Entitlements<PostgresEntitlementCache, S>;

pub struct PlatformServices<S = HubTicketSource> {
    pub router: Router,
    pub entitlements: ProductEntitlements<S>,
{% if context.auth_enabled %}    /// Organization routes that need the caller's `Principal`.
    pub organization_routes: Router,
{% endif %}}

pub fn compose(
    pool: PgPool,
    config: &ProductConfig,
{% if context.auth_enabled %}    erasures: PostgresErasureStore,
{% endif %}) -> Result<PlatformServices, Box<dyn std::error::Error>> {
    let source = if config.platform.standalone() {
        None
    } else {
        Some(Arc::new(HubTicketSource::new(
            &config.platform,
            &config.platform_hub,
        )?))
    };
    compose_with(pool, config, {% if context.auth_enabled %}erasures, {% endif %}source, LoggingPlatformEvents)
}

{% if context.auth_enabled %}/// The product erasure of this configuration. With a hub it also erases and fences the suite
/// subject, the key of the entitlement rows.
///
/// # Errors
///
/// The errors of [`crate::profile_erasure`].
pub fn product_erasure(
    pool: PgPool,
    config: &ProductConfig,
) -> Result<PostgresProfileErasure, baukit_audit::AuditError> {
    Ok(crate::profile_erasure(pool)?
        .with_identity_domain(config.platform_hub.identity_domain.clone()))
}

{% endif %}/// Products supply their event port and may replace the ticket source with a refreshing credential adapter.
pub fn compose_with<S: EntitlementSource, E: PlatformEvents>(
    pool: PgPool,
    config: &ProductConfig,
{% if context.auth_enabled %}    erasures: PostgresErasureStore,
{% endif %}    source: Option<Arc<S>>,
    events: E,
) -> Result<PlatformServices<S>, Box<dyn std::error::Error>> {
{% if context.auth_enabled %}    let cache = Arc::new(PostgresEntitlementCache::new(pool.clone()).with_erasure_fence(erasures));
{% else %}    let cache = Arc::new(PostgresEntitlementCache::new(pool.clone()));
{% endif %}    let inbox = Arc::new(PostgresPlatformInbox::new({% if context.auth_enabled %}pool{% else %}pool.clone(){% endif %}));
    let entitlements = config.platform.entitlements(
        Arc::<PostgresEntitlementCache>::clone(&cache),
        source.clone(),
    )?;
    let product = ProductPlatformHandler(events);
{% if context.auth_enabled %}    let membership_trace = MembershipTrace::from_env(&crate::trace_process("api"), "r1")?;
    let plan = organization_plan(
        &config.platform,
        &config.platform_hub,
        Arc::<PostgresEntitlementCache>::clone(&cache),
    )?
    .map(|plan| Arc::new(plan.with_membership_trace(membership_trace.clone())));
{% endif %}    let handler = match source {
        Some(source) => EitherHandler::Left(EntitlementEventHandler::new(
            config.platform.product_id.clone(),
            cache,
            source,
            Arc::new(product),
        )),
        None => EitherHandler::Right(product),
    };
{% if context.auth_enabled %}    // Hub membership events evict this replica's cached roles before the product sees them.
    let organization_routes = organization_membership_router(OrganizationApi::new(
        plan.clone(),
        config.platform_hub.identity_domain.clone(),
    ));
    let handler = match plan {
        Some(plan) => EitherHandler::Left(
            MembershipEvictionHandler::new(plan, Arc::new(handler)).with_trace(membership_trace),
        ),
        None => EitherHandler::Right(handler),
    };
{% endif %}{% if not context.auth_enabled %}    // Erased subjects are fenced before the entitlement handler pulls a fresh snapshot.
    let handler = ErasedSubjectFilter::new(pool, handler);
{% endif %}    let handler = Arc::new(handler);
    let router = match config.platform.receiver(inbox, handler)? {
        Some(receiver) => baukit_suite::platform::router(receiver),
        None => Router::new(),
    };
    Ok(PlatformServices {
        router,
        entitlements,
{% if context.auth_enabled %}        organization_routes,
{% endif %}    })
}
{% if not context.auth_enabled %}
/// Reports committed erasures to the hub, oldest first. Stops at the first failed report,
/// so the next run retries it.
pub async fn report_erasures<R: ErasureCompletions>(
    erasures: &PostgresPlatformErasures,
    completions: &R,
) -> Result<u64, baukit_suite::platform::PlatformError> {
    let mut reported = 0;
    loop {
        let pending = erasures.unreported(ERASURE_REPORT_BATCH).await?;
        if pending.is_empty() {
            return Ok(reported);
        }
        for erasure_id in pending {
            completions.report(erasure_id).await?;
            erasures.mark_reported(erasure_id).await?;
            reported += 1;
        }
    }
}

/// Deletes fences of erasures the hub acknowledged more than 30 days ago.
pub async fn purge_erasure_fences(
    erasures: &PostgresPlatformErasures,
) -> Result<u64, baukit_suite::platform::PlatformError> {
    let cutoff = jiff::Timestamp::now() - jiff::SignedDuration::from_hours(24 * ERASURE_FENCE_DAYS);
    let mut total = 0;
    loop {
        let removed = erasures
            .purge_reported_before(cutoff, ERASURE_FENCE_PURGE_BATCH)
            .await?;
        total += removed;
        if removed == 0 {
            return Ok(total);
        }
    }
}

/// Starts the hub erasure reporter in hub mode, and starts it again after a panic. Standalone mode
/// receives no erasure requests, so it starts nothing.
///
/// # Errors
///
/// Returns an error when the hub erasure settings are invalid.
pub fn spawn_erasure_reports(
    tasks: &mut TaskSupervisor,
    pool: PgPool,
    config: &ProductConfig,
    shutdown: &ShutdownToken,
) -> Result<(), Box<dyn std::error::Error>> {
    if config.platform.standalone() {
        return Ok(());
    }
    let completions = Arc::new(HubErasureCompletions::new(
        &config.platform,
        &config.platform_hub,
    )?);
    let erasures = Arc::new(PostgresPlatformErasures::new(pool));
    let spec = LoopSpec::new(ERASURE_REPORTS, ERASURE_REPORT_INTERVAL)?;
    let restart = RestartPolicy::Restart {
        max_restarts: ERASURE_REPORT_RESTARTS,
    };
    let shutdown = shutdown.child_token();
    tasks.spawn(ERASURE_REPORTS, restart, move || {
        let (erasures, completions) = (Arc::clone(&erasures), Arc::clone(&completions));
        let (spec, shutdown) = (spec.clone(), shutdown.clone());
        async move {
            supervised_loop(spec, &shutdown, || async {
                report_erasures(&erasures, completions.as_ref()).await?;
                purge_erasure_fences(&erasures).await.map(|_| ())
            })
            .await;
        }
    });
    Ok(())
}
{% endif -%}
