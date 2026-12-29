use baukit_auth::access::Permission;

/// A new AI assistant asks for this permission first.
pub const ITEMS_READ: Permission = Permission::new("items:read").on_by_default();
pub const ITEMS_WRITE: Permission = Permission::new("items:write");
/// The user can keep the last word on each deletion of an agent.
pub const ITEMS_DELETE: Permission = Permission::new("items:delete").askable();
