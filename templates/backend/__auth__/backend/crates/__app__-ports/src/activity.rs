use baukit_audit::ActivityAction;

use crate::pending_actions::DeleteItem;

/// The kind of an item in the activity feed.
pub const ITEM_TARGET: &str = "item";

/// What a person or an agent did with an item, for the activity feed of the account.
///
/// Give each new write of the product a value here, a label in the web and mobile apps, and record
/// it in the transaction of the write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemActivity {
    Created,
    Updated,
    Deleted,
}

impl ItemActivity {
    pub const ALL: [Self; 3] = [Self::Created, Self::Updated, Self::Deleted];

    /// What a pending action of `kind` does once the user approves it.
    #[must_use]
    pub fn asked_by(kind: &str) -> Option<Self> {
        (kind == DeleteItem::KIND).then_some(Self::Deleted)
    }
}

impl ActivityAction for ItemActivity {
    fn code(&self) -> &'static str {
        match self {
            Self::Created => "item.created",
            Self::Updated => "item.updated",
            Self::Deleted => "item.deleted",
        }
    }

    fn target_kind(&self) -> Option<&'static str> {
        Some(ITEM_TARGET)
    }

    fn merges_repeats(&self) -> bool {
        matches!(self, Self::Updated)
    }
}
