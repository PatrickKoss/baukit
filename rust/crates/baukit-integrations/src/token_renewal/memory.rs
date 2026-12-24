use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use tokio::time::Instant;
use uuid::Uuid;

use super::{
    grant::TokensDigest,
    store::{
        ClaimOutcome, EarlierRequests, RenewalClaim, RenewalEnd, RenewalRequest, RenewalStore,
        RenewalStoreError,
    },
};

struct Asked {
    tokens: TokensDigest,
    attempts: u32,
    retry_at: Instant,
    refused: bool,
}

#[derive(Default)]
struct Row {
    held: Option<(Uuid, Instant)>,
    asked: Option<Asked>,
}

type Rows = BTreeMap<(Uuid, Uuid), Row>;

/// A [`RenewalStore`] in the memory of one process, for tests. Clones share the rows.
///
/// Two instances of a service would not see each other's claims.
#[derive(Clone, Default)]
pub struct InMemoryRenewalStore(Arc<Mutex<Rows>>);

impl InMemoryRenewalStore {
    fn rows(&self) -> MutexGuard<'_, Rows> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn own<'a>(rows: &'a mut Rows, claim: &RenewalClaim) -> Option<&'a mut Row> {
    rows.get_mut(&(claim.owner_id, claim.scope_id))
        .filter(|row| row.held.is_some_and(|(id, _)| id == claim.claim_id))
}

impl RenewalStore for InMemoryRenewalStore {
    async fn claim(
        &self,
        claim: &RenewalClaim,
        lease: Duration,
    ) -> Result<ClaimOutcome, RenewalStoreError> {
        let now = Instant::now();
        let mut rows = self.rows();
        let row = rows.entry((claim.owner_id, claim.scope_id)).or_default();
        let until = match row.held {
            Some((id, until)) if id == claim.claim_id => until.max(now + lease),
            Some((_, until)) if until > now => return Ok(ClaimOutcome::Busy),
            _ => now + lease,
        };
        row.held = Some((claim.claim_id, until));
        let earlier = row.asked.as_ref().map(|asked| EarlierRequests {
            tokens: asked.tokens,
            attempts: asked.attempts,
            wait: asked.retry_at.saturating_duration_since(now),
            refused: asked.refused,
        });
        Ok(ClaimOutcome::Claimed(earlier))
    }

    async fn record_request(
        &self,
        claim: &RenewalClaim,
        request: &RenewalRequest,
    ) -> Result<bool, RenewalStoreError> {
        let now = Instant::now();
        let mut rows = self.rows();
        let Some(row) = own(&mut rows, claim) else {
            return Ok(false);
        };
        row.held = Some((claim.claim_id, now + request.lease));
        row.asked = Some(Asked {
            tokens: request.tokens,
            attempts: request.attempt,
            retry_at: now + request.pause,
            refused: false,
        });
        Ok(true)
    }

    async fn end(&self, claim: &RenewalClaim, end: RenewalEnd) -> Result<(), RenewalStoreError> {
        let mut rows = self.rows();
        let Some(row) = own(&mut rows, claim) else {
            return Ok(());
        };
        row.held = None;
        match (&mut row.asked, end) {
            (Some(asked), RenewalEnd::Refused) => asked.refused = true,
            (Some(asked), RenewalEnd::Wait(wait)) => {
                asked.retry_at = asked.retry_at.max(Instant::now() + wait);
            }
            (None, _) | (_, RenewalEnd::Forget) => {
                rows.remove(&(claim.owner_id, claim.scope_id));
            }
        }
        Ok(())
    }

    async fn forget(&self, owner_id: Uuid, scope_id: Uuid) -> Result<(), RenewalStoreError> {
        let now = Instant::now();
        self.rows().retain(|key, row| {
            *key != (owner_id, scope_id) || row.held.is_some_and(|(_, until)| until > now)
        });
        Ok(())
    }
}
