//! The activity feed of an account, for `GET /me/activity` and `GET /me/export`.

use std::sync::Arc;

use axum::extract::FromRef;
use baukit_audit::{
    ACTIVITY_RETENTION, ActivityDecision, ActivityEntry, ActivityError, ActivityFilter, ActivityLog,
    Code, FeedOwner, MAX_ACTIVITY_PERIOD, Outcome, RecordedActor, Via,
};
use baukit_core::pagination::{MAX_PAGE_LIMIT, PageParams};
use baukit_data_subject::activity::ActivityService;
use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use uuid::Uuid;

use crate::{ApiPorts, ApiState};

/// The most entries that an export holds, the newest ones.
pub const MAX_EXPORTED_ACTIVITY: usize = 10_000;
/// Puts the entries of the request's own millisecond into the period, whose end is excluded.
const AFTER_NOW: SignedDuration = SignedDuration::from_secs(1);

/// The activity feed and the names of what is on it.
#[derive(Clone)]
pub struct ActivityApi<L, N> {
    pub log: L,
    pub labels: N,
}

impl<P: ApiPorts> FromRef<ApiState<P>>
    for ActivityService<P::Activity, P::ActivityLabels, P::Users>
{
    fn from_ref(state: &ApiState<P>) -> Self {
        let ActivityApi { log, labels } = state.activity.clone();
        Self::new(log, labels, Arc::clone(state.users.repository()))
    }
}

/// One entry of the feed as the export holds it. It has the ids that the feed stores, no names.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportedActivity {
    pub id: Uuid,
    pub occurred_at: Timestamp,
    pub action: String,
    pub outcome: Outcome,
    /// `owner`, `member`, `support` or `system`.
    pub actor: &'static str,
    /// The credential, only when the owner of the account acted.
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub via: Option<ExportedVia>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_id: Option<Uuid>,
    /// How many objects or repeats the entry counts.
    pub count: u64,
    /// What the owner answered to an agent that had to ask first.
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub decision: Option<ExportedDecision>,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportedDecision {
    /// `approved` or `rejected`.
    pub decision: &'static str,
    pub pending_action_id: Uuid,
}

impl From<ActivityDecision> for ExportedDecision {
    fn from(decision: ActivityDecision) -> Self {
        let (decision, pending_action_id) = match decision {
            ActivityDecision::Approved(id) => ("approved", id),
            ActivityDecision::Rejected(id) => ("rejected", id),
        };
        Self {
            decision,
            pending_action_id,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportedVia {
    pub via: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via_id: Option<Uuid>,
}

impl From<Via> for ExportedVia {
    fn from(via: Via) -> Self {
        let (via, via_id) = match via {
            Via::Session => ("session", None),
            Via::ApiToken(id) => ("api_token", Some(id)),
            Via::OauthClient(id) => ("oauth_client", Some(id)),
            Via::System => ("system", None),
        };
        Self { via, via_id }
    }
}

impl From<ActivityEntry> for ExportedActivity {
    fn from(entry: ActivityEntry) -> Self {
        let actor = match entry.actor {
            RecordedActor::Owner => "owner",
            RecordedActor::Member(_) | RecordedActor::FormerMember => "member",
            RecordedActor::Support => "support",
            RecordedActor::System => "system",
        };
        Self {
            id: entry.id,
            occurred_at: entry.occurred_at,
            action: entry.action.as_str().to_owned(),
            outcome: entry.outcome,
            actor,
            via: (entry.actor == RecordedActor::Owner).then(|| entry.via.into()),
            target_kind: entry
                .target_kind
                .as_ref()
                .map(Code::as_str)
                .map(str::to_owned),
            target_id: entry.target_id,
            count: entry.count.get(),
            decision: entry.decision.map(Into::into),
        }
    }
}

impl<L: ActivityLog, N> ActivityApi<L, N> {
    /// Reads the feed of an account for its export, newest first, at most
    /// [`MAX_EXPORTED_ACTIVITY`] entries.
    ///
    /// # Errors
    ///
    /// The errors of [`ActivityLog::list`].
    pub async fn export(
        &self,
        account: Uuid,
        now: Timestamp,
    ) -> Result<Vec<ExportedActivity>, ActivityError> {
        let oldest = now
            .saturating_sub(ACTIVITY_RETENTION)
            .unwrap_or(Timestamp::MIN);
        let mut to = now.saturating_add(AFTER_NOW).unwrap_or(Timestamp::MAX);
        let mut entries = Vec::new();
        while to > oldest && entries.len() < MAX_EXPORTED_ACTIVITY {
            let from = to
                .saturating_sub(MAX_ACTIVITY_PERIOD)
                .unwrap_or(Timestamp::MIN);
            let filter = ActivityFilter::new(from, to)?;
            self.export_period(account, &filter, &mut entries).await?;
            to = from;
        }
        entries.truncate(MAX_EXPORTED_ACTIVITY);
        Ok(entries)
    }

    async fn export_period(
        &self,
        account: Uuid,
        filter: &ActivityFilter,
        entries: &mut Vec<ExportedActivity>,
    ) -> Result<(), ActivityError> {
        let mut cursor = None;
        while entries.len() < MAX_EXPORTED_ACTIVITY {
            let page = PageParams::new(Some(MAX_PAGE_LIMIT), cursor)?;
            let page = self
                .log
                .list(FeedOwner::Account(account), filter, &page)
                .await?;
            entries.extend(page.items.into_iter().map(ExportedActivity::from));
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        Ok(())
    }
}
