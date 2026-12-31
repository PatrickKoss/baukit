use super::{
    ChainedPrepared, EventContext, PlatformError, PlatformEvent, PlatformEventHandler,
    PlatformEventKind, Unprepared,
};
use baukit_core::clock::{Clock, SystemClock};
use std::sync::Arc;

/// Tells whether a person of the hub uses this product.
pub trait KnownSubjectLookup: Send + Sync + 'static {
    /// `Ok(false)` only when the store answered that it holds no account for `suite_subject`. A
    /// store that did not answer is an error.
    fn is_known(
        &self,
        suite_subject: &str,
    ) -> impl Future<Output = Result<bool, PlatformError>> + Send;
}

/// A prepared handler for an event that needs no more work. The inbox records the receipt.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Acknowledge;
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

/// Drops `entitlements.changed` for people this product does not know, before `next` pulls a
/// ticket for them. The event is acknowledged. When the lookup fails, the event stays open and the
/// hub sends it again. All other events go to `next`.
///
/// Wrap [`EntitlementEventHandler`](super::EntitlementEventHandler) with it. A person who signs in
/// later gets the plan from the first read of [`Entitlements`](super::Entitlements).
pub struct KnownSubjects<S, N> {
    subjects: Arc<S>,
    next: Arc<N>,
}
impl<S: KnownSubjectLookup, N: PlatformEventHandler> KnownSubjects<S, N> {
    pub fn new(subjects: Arc<S>, next: Arc<N>) -> Self {
        Self { subjects, next }
    }
}
impl<S: KnownSubjectLookup, N: PlatformEventHandler> PlatformEventHandler for KnownSubjects<S, N> {
    type Prepared = ChainedPrepared<Acknowledge, N::Prepared>;
    async fn prepare(
        &self,
        event: &PlatformEvent,
    ) -> Result<Option<Self::Prepared>, PlatformError> {
        self.prepare_at(event, SystemClock.now()).await
    }
    async fn prepare_at(
        &self,
        event: &PlatformEvent,
        now: jiff::Timestamp,
    ) -> Result<Option<Self::Prepared>, PlatformError> {
        if let PlatformEventKind::EntitlementsChanged(changed) = event.kind() {
            let known = self
                .subjects
                .is_known(&changed.suite_subject)
                .await
                .map_err(|_| PlatformError::Unavailable)?;
            if !known {
                return Ok(Some(ChainedPrepared::Own(Acknowledge)));
            }
        }
        Ok(self
            .next
            .prepare_at(event, now)
            .await?
            .map(ChainedPrepared::Next))
    }
    async fn handle(
        &self,
        event: &PlatformEvent,
        context: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        self.next.handle(event, context).await
    }
}
