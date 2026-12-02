use std::future::Future;

use baukit_suite::platform::{EventContext, PlatformError, PlatformEvent};

/// Product policy for hub events. Use the receipt transaction for product writes.
pub trait PlatformEvents: Send + Sync + 'static {
    fn handle<'a>(
        &'a self,
        event: &'a PlatformEvent,
        context: &'a mut EventContext<'_>,
    ) -> impl Future<Output = Result<(), PlatformError>> + Send + 'a;
}
{% if not context.auth_enabled %}
/// Tells the hub that this product finished an erasure it requested.
/// The hub must treat a repeated report for the same `erasure_id` as one report.
pub trait ErasureCompletions: Send + Sync + 'static {
    fn report(
        &self,
        erasure_id: uuid::Uuid,
    ) -> impl Future<Output = Result<(), PlatformError>> + Send;
}
{% endif -%}
