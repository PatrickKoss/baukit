use baukit_suite::platform::{
    EventContext, PlatformError, PlatformEvent, PlatformEventHandler, Unprepared,
};
use {{ context.app_crate }}_ports::PlatformEvents;

pub struct ProductPlatformHandler<E>(pub E);

impl<E: PlatformEvents> PlatformEventHandler for ProductPlatformHandler<E> {
    type Prepared = Unprepared;
    #[tracing::instrument(skip_all, err)]
    async fn handle(
        &self,
        event: &PlatformEvent,
        context: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        self.0.handle(event, context).await
    }
}
