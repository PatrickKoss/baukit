//! What an agent asks the user to approve. Add a payload here for each kind of action.

use baukit_auth::pending_action::PendingAction;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The deletion of the item at the revision that the user saw.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeleteItem {
    pub item_id: Uuid,
    pub revision: i64,
}

impl DeleteItem {
    pub const KIND: &str = "item.delete";

    /// Reads the payload of `action`. A decided action has none, and one of another kind neither.
    #[must_use]
    pub fn from_action(action: &PendingAction) -> Option<Self> {
        if action.kind != Self::KIND {
            return None;
        }
        Self::deserialize(action.payload.as_ref()?).ok()
    }
}
