use baukit_core::pagination::{Page, PageKey, PageParams};
use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use uuid::Uuid;

use super::{ActivityEntry, ActivityError, FeedOwner, ids::first_id_from};
use crate::Code;

const DAY_HOURS: i64 = 24;
const THREE_CALENDAR_MONTHS_DAYS: i64 = 92;

/// The longest period one query may cover, three calendar months.
pub const MAX_ACTIVITY_PERIOD: SignedDuration =
    SignedDuration::from_hours(THREE_CALENDAR_MONTHS_DAYS * DAY_HOURS);

/// The most action codes one query may name.
pub const MAX_ACTIVITY_ACTIONS: usize = 32;

/// How the action of an entry was made.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ViaFilter {
    /// The owner in the own session, without an API token or an agent.
    OwnSession,
    /// The API token or client grant with this id.
    Credential(Uuid),
}

/// Which entries of a feed to read. A filter that exists is within the limits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityFilter {
    first: Uuid,
    end: Uuid,
    pub(super) actions: Vec<Code>,
    pub(super) via: Option<ViaFilter>,
    pub(super) target_id: Option<Uuid>,
}

impl ActivityFilter {
    /// Entries at `from` or later and before `to`.
    ///
    /// # Errors
    ///
    /// [`ActivityError::InvalidInput`] when the period is empty or longer than
    /// [`MAX_ACTIVITY_PERIOD`].
    pub fn new(from: Timestamp, to: Timestamp) -> Result<Self, ActivityError> {
        if from >= to {
            return Err(ActivityError::InvalidInput("the period is empty"));
        }
        if from.duration_until(to) > MAX_ACTIVITY_PERIOD {
            return Err(ActivityError::InvalidInput(
                "the period is longer than three months",
            ));
        }
        Ok(Self {
            first: first_id_from(from),
            end: first_id_from(to),
            actions: Vec::new(),
            via: None,
            target_id: None,
        })
    }

    /// Only entries with one of these codes. An empty list keeps every action.
    ///
    /// # Errors
    ///
    /// [`ActivityError::InvalidInput`] for more than [`MAX_ACTIVITY_ACTIONS`] codes.
    pub fn with_actions(mut self, mut actions: Vec<Code>) -> Result<Self, ActivityError> {
        if actions.len() > MAX_ACTIVITY_ACTIONS {
            return Err(ActivityError::InvalidInput("more than 32 action codes"));
        }
        actions.sort_unstable_by(|left, right| left.as_str().cmp(right.as_str()));
        actions.dedup();
        self.actions = actions;
        Ok(self)
    }

    /// Only entries made this way.
    #[must_use]
    pub const fn with_via(mut self, via: ViaFilter) -> Self {
        self.via = Some(via);
        self
    }

    /// Only entries about this object.
    #[must_use]
    pub const fn with_target_id(mut self, target_id: Uuid) -> Self {
        self.target_id = Some(target_id);
        self
    }
}

/// What a cursor is bound to.
#[derive(Serialize)]
struct CursorScope<'a> {
    owner_kind: &'static str,
    owner_id: Uuid,
    first: Uuid,
    end: Uuid,
    actions: &'a [Code],
    via: Option<ViaFilter>,
    target_id: Option<Uuid>,
}

/// One checked page request: the ids from `first` and before `end`, newest first.
pub(super) struct PageQuery<'a> {
    pub(super) filter: &'a ActivityFilter,
    pub(super) first: Uuid,
    pub(super) end: Uuid,
    scope: CursorScope<'a>,
    page: PageParams,
}

impl<'a> PageQuery<'a> {
    pub(super) fn new(
        owner: FeedOwner,
        filter: &'a ActivityFilter,
        page: &PageParams,
    ) -> Result<Self, ActivityError> {
        let page = PageParams::new(Some(page.limit), page.cursor.clone())?;
        let scope = CursorScope {
            owner_kind: owner.kind(),
            owner_id: owner.id(),
            first: filter.first,
            end: filter.end,
            actions: &filter.actions,
            via: filter.via,
            target_id: filter.target_id,
        };
        let last_seen = page
            .decode_cursor(&scope)?
            .map(|cursor| cursor.page_key::<Uuid>())
            .transpose()?;
        Ok(Self {
            filter,
            first: filter.first,
            end: last_seen.map_or(filter.end, |key| key.id.min(filter.end)),
            scope,
            page,
        })
    }

    /// One row more than the page, which tells whether another page follows.
    pub(super) fn fetch_limit(&self) -> Result<i64, ActivityError> {
        Ok(self.page.fetch_limit()?)
    }

    pub(super) fn page_of(
        &self,
        rows: Vec<ActivityEntry>,
    ) -> Result<Page<ActivityEntry>, ActivityError> {
        Ok(Page::from_rows(rows, &self.page, &self.scope, |entry| {
            PageKey::new(entry.id.to_string(), entry.id)
        })?)
    }
}
