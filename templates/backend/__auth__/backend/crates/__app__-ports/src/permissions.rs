use baukit_auth::access::Permission;

use crate::activity::ITEM_TARGET;

/// A new AI assistant asks for this permission first.
pub const ITEMS_READ: Permission = Permission::new("items:read")
    .within(ITEM_TARGET)
    .on_by_default();
pub const ITEMS_WRITE: Permission = Permission::new("items:write").within(ITEM_TARGET);
/// The user can keep the last word on each deletion of an agent.
pub const ITEMS_DELETE: Permission = Permission::new("items:delete")
    .within(ITEM_TARGET)
    .askable();
