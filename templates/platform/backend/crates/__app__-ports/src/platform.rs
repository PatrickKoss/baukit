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
