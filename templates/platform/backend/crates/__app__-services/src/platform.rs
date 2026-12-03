use baukit_telemetry::tracing;
use {{ context.app_crate }}_ports::PlatformEvents;

use baukit_suite::platform::{EventContext, PlatformError, PlatformEvent, PlatformEventKind};

/// Replace with product policy before enabling hub erasure deliveries.
pub struct LoggingPlatformEvents;

impl PlatformEvents for LoggingPlatformEvents {
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn handle(
        &self,
        event: &PlatformEvent,
        _context: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        if matches!(event.kind(), PlatformEventKind::ErasureRequested(_)) {
            tracing::warn!(message = "platform erasure requires a product handler");
            return Err(PlatformError::Unavailable);
        }
        tracing::info!(event_type = %event.envelope().event_type, message = "platform event received");
        Ok(())
    }
}
