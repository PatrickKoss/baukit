use super::*;
use std::collections::BTreeMap;
use tokio::sync::Mutex;

/// Test adapter. Receipts last for the adapter's lifetime. A cancelled or failed
/// handler leaves no receipt. Product memory side effects must tolerate replay.
#[derive(Default)]
pub struct InMemoryPlatformInbox {
    receipts: Mutex<BTreeMap<String, [u8; 32]>>,
}
impl PlatformInbox for InMemoryPlatformInbox {
    async fn receive<H: PlatformEventHandler>(
        &self,
        event: &PlatformEvent,
        body_hash: [u8; 32],
        handler: &H,
    ) -> Result<ReceiptOutcome, PlatformError> {
        {
            let receipts = self.receipts.lock().await;
            if let Some(previous) = receipts.get(&event.envelope().event_id) {
                return if *previous == body_hash {
                    Ok(ReceiptOutcome::Duplicate)
                } else {
                    Err(PlatformError::EventIdConflict)
                };
            }
        }
        let known = !matches!(event.kind(), PlatformEventKind::Unknown);
        let prepared = if known {
            handler.prepare(event).await?
        } else {
            None
        };
        let mut receipts = self.receipts.lock().await;
        if let Some(previous) = receipts.get(&event.envelope().event_id) {
            return if *previous == body_hash {
                Ok(ReceiptOutcome::Duplicate)
            } else {
                Err(PlatformError::EventIdConflict)
            };
        }
        if known {
            handle_prepared(
                handler,
                prepared.as_ref(),
                event,
                &mut EventContext::detached(),
            )
            .await?;
        }
        receipts.insert(event.envelope().event_id.clone(), body_hash);
        Ok(ReceiptOutcome::Applied)
    }
}
