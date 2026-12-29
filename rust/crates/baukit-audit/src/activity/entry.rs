use std::num::{NonZeroU32, NonZeroU64};

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    ActivityError,
    ids::{first_id_from, stamp},
};
use crate::{Code, Outcome, Via};

/// How far a repeated edit may be from the entry that counts it.
const MERGE_WINDOW: SignedDuration = SignedDuration::from_mins(10);

/// The action list of a product. An enum of the product implements it, so no text of a user gets
/// into the feed.
pub trait ActivityAction: Send + Sync {
    /// The code of the action, such as `note.deleted`, with the characters of a [`Code`].
    fn code(&self) -> &'static str;

    /// The kind of object it acts on, such as `note`, with the characters of a [`Code`].
    fn target_kind(&self) -> Option<&'static str>;

    /// Whether repeats on one object within 10 minutes of an entry count in that entry.
    ///
    /// `true` fits an edit that an editor saves again and again. The entry keeps the time of the
    /// first one, so answer `false` for actions whose order matters, such as delete and restore.
    fn merges_repeats(&self) -> bool;
}

/// Whose feed an entry is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FeedOwner {
    Account(Uuid),
    Organization(Uuid),
}

impl FeedOwner {
    pub(crate) const fn kind(self) -> &'static str {
        match self {
            Self::Account(_) => "account",
            Self::Organization(_) => "organization",
        }
    }

    pub(crate) const fn id(self) -> Uuid {
        match self {
            Self::Account(id) | Self::Organization(id) => id,
        }
    }
}

/// Who acted, for a new entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActivityActor {
    /// The owner of the feed.
    Owner,
    /// A member of the organization, by account id.
    Member(Uuid),
    /// Support staff. The feed never says which person.
    Support,
    /// The service itself.
    System,
}

/// Who acted, read from the feed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordedActor {
    Owner,
    /// A member of the organization, by account id.
    Member(Uuid),
    /// A member whose account is erased.
    FormerMember,
    Support,
    System,
}

/// What the owner of the feed answered to an agent that had to ask first, with the id of the pending
/// action. Only the owner's own session can answer, never a token or an agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "decision",
    content = "pending_action_id",
    rename_all = "snake_case"
)]
pub enum ActivityDecision {
    /// The owner approved the action, and the entry records that it ran.
    Approved(Uuid),
    /// The owner said no. Record it with [`Outcome::Denied`], because the action did not run.
    Rejected(Uuid),
}

/// One thing that happened, before the feed stores it.
#[derive(Clone, Copy, Debug)]
pub struct NewActivity<A> {
    pub owner: FeedOwner,
    pub actor: ActivityActor,
    /// Take it from the authenticated principal, never from a request body.
    pub via: Via,
    pub action: A,
    /// The one object the action changed. `None` for a batch.
    pub target: Option<Uuid>,
    /// How many objects a batch changed, 1 for a single object.
    pub count: NonZeroU32,
    pub outcome: Outcome,
    /// The answer of the owner, when an agent had to ask first. Such an entry counts no repeats.
    pub decision: Option<ActivityDecision>,
}

/// One line of a feed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityEntry {
    pub id: Uuid,
    /// The time of the first action the entry counts, in whole milliseconds.
    pub occurred_at: Timestamp,
    pub action: Code,
    pub outcome: Outcome,
    pub actor: RecordedActor,
    pub via: Via,
    pub target_kind: Option<Code>,
    pub target_id: Option<Uuid>,
    pub count: NonZeroU64,
    pub decision: Option<ActivityDecision>,
}

/// What two entries have in common when the later one only raises the count of the earlier one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Subject {
    pub(super) actor: ActivityActor,
    pub(super) via: Via,
    pub(super) action: Code,
    pub(super) target_kind: Option<Code>,
    pub(super) target_id: Option<Uuid>,
    pub(super) outcome: Outcome,
    pub(super) decision: Option<ActivityDecision>,
}

/// A checked [`NewActivity`] with its id.
#[derive(Clone, Debug)]
pub(super) struct Draft {
    pub(super) owner: FeedOwner,
    pub(super) subject: Subject,
    pub(super) id: Uuid,
    pub(super) occurred_at: Timestamp,
    pub(super) count: i64,
    pub(super) merges: Option<MergeRange>,
}

/// The ids of the entries that may count a repeat: from `first`, before `end`.
#[derive(Clone, Copy, Debug)]
pub(super) struct MergeRange {
    pub(super) first: Uuid,
    pub(super) end: Uuid,
}

impl MergeRange {
    fn around(at: Timestamp) -> Self {
        let first = at.saturating_sub(MERGE_WINDOW).unwrap_or(Timestamp::MIN);
        let end = at.saturating_add(MERGE_WINDOW).unwrap_or(Timestamp::MAX);
        Self {
            first: first_id_from(first),
            end: first_id_from(end),
        }
    }
}

impl Draft {
    pub(super) fn new<A: ActivityAction>(
        activity: &NewActivity<A>,
        at: Timestamp,
    ) -> Result<Self, ActivityError> {
        let action = &activity.action;
        let target_kind = action.target_kind().map(code).transpose()?;
        if activity.target.is_some() && target_kind.is_none() {
            return Err(ActivityError::InvalidInput(
                "an action with a target needs a target kind",
            ));
        }
        let (occurred_at, id) = stamp(at)?;
        let merges =
            action.merges_repeats() && activity.target.is_some() && activity.decision.is_none();
        Ok(Self {
            owner: activity.owner,
            subject: Subject {
                actor: activity.actor,
                via: activity.via,
                action: code(action.code())?,
                target_kind,
                target_id: activity.target,
                outcome: activity.outcome,
                decision: activity.decision,
            },
            id,
            occurred_at,
            count: i64::from(activity.count.get()),
            merges: merges.then(|| MergeRange::around(occurred_at)),
        })
    }
}

fn code(value: &'static str) -> Result<Code, ActivityError> {
    Code::new(value).map_err(|_| {
        ActivityError::InvalidInput("action codes are 1 to 64 bytes of a-z, 0-9 and ._:-")
    })
}
