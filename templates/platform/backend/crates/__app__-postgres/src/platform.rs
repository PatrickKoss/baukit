use std::sync::Arc;

use baukit_suite::platform::{
    EventContext, PlatformError, PlatformEvent, PlatformEventHandler, Unprepared,
};
use {{ context.app_crate }}_ports::PlatformEvents;

pub struct ProductPlatformHandler(pub Arc<dyn PlatformEvents>);

impl PlatformEventHandler for ProductPlatformHandler {
    type Prepared = Unprepared;
    async fn handle(
        &self,
        event: &PlatformEvent,
        context: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        self.0.handle(event, context).await
    }
}
