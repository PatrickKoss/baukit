use std::collections::BTreeSet;

use baukit_audit::{ActivityAction as _, SecurityActivity};
use serde_json::{Value, json};

use {{ context.app_crate }}_ports::activity::ItemActivity;

/// The version of the format of `backend/activity-actions.json`.
const ACTION_LIST_VERSION: u32 = 1;

/// The code of every action that an activity feed of this product can hold.
#[must_use]
pub fn activity_actions() -> BTreeSet<&'static str> {
    let security = SecurityActivity::ALL.iter().map(|action| action.code());
    let items = ItemActivity::ALL.iter().map(|action| action.code());
    security.chain(items).collect()
}

/// The actions as `backend/activity-actions.json` pins them. The apps have a label for each one.
#[must_use]
pub fn activity_action_list() -> Value {
    json!({"actions": activity_actions(), "version": ACTION_LIST_VERSION})
}
