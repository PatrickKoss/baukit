use std::sync::Arc;

use baukit_core::clock::{Clock as _, SystemClock};
use jiff::Timestamp;
use uuid::Uuid;

use super::MemberCopy;
use crate::platform::{
    EventContext, PlatformError, PlatformEvent, PlatformEventHandler, PlatformEventKind,
    SubjectAccounts,
};

/// Stores in the receipt transaction whom an event about seats, memberships or an organization
/// concerns, and hands every event to `next`.
///
/// It does not call the hub, so a slow hub never makes an event wait. The job of
/// [`MemberJobs`](super::MemberJobs) reads the hub after the commit.
pub struct MemberCopyHandler<C, N> {
    copy: Arc<C>,
    next: Arc<N>,
}

impl<C, N> MemberCopyHandler<C, N> {
    pub const fn new(copy: Arc<C>, next: Arc<N>) -> Self {
        Self { copy, next }
    }
}

impl<D, A, P, S, N> PlatformEventHandler for MemberCopyHandler<MemberCopy<D, A, P, S>, N>
where
    D: Send + Sync + 'static,
    A: SubjectAccounts,
    P: Send + Sync + 'static,
    S: Send + Sync + 'static,
    N: PlatformEventHandler,
{
    type Prepared = MemberCopyHandler<MemberCopy<D, A, P, S>, N::Prepared>;

    async fn prepare(
        &self,
        event: &PlatformEvent,
    ) -> Result<Option<Self::Prepared>, PlatformError> {
        self.prepare_at(event, SystemClock.now()).await
    }

    async fn prepare_at(
        &self,
        event: &PlatformEvent,
        now: Timestamp,
    ) -> Result<Option<Self::Prepared>, PlatformError> {
        let prepared = self.next.prepare_at(event, now).await?;
        Ok(prepared.map(|next| MemberCopyHandler::new(Arc::clone(&self.copy), Arc::new(next))))
    }

    async fn handle(
        &self,
        event: &PlatformEvent,
        context: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        if let Some((organization, subject)) = concerns(event.kind()) {
            let connection = context.postgres().ok_or(PlatformError::Unavailable)?;
            self.copy
                .note_event(connection, organization, subject, SystemClock.now())
                .await
                .map_err(|_| PlatformError::Unavailable)?;
        }
        self.next.handle(event, context).await
    }
}

fn concerns(event: &PlatformEventKind) -> Option<(Uuid, Option<&str>)> {
    match event {
        PlatformEventKind::SeatChanged(seat) => {
            Some((seat.organization_id, Some(&seat.suite_subject)))
        }
        PlatformEventKind::OrganizationMembershipChanged(membership) => {
            Some((membership.organization_id, Some(&membership.suite_subject)))
        }
        PlatformEventKind::OrganizationUpdated(organization) => {
            Some((organization.organization_id, None))
        }
        _ => None,
    }
}
