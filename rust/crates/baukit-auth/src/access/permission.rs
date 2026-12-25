use std::fmt;

/// Longest permission, in bytes. An audit code has the same limit and holds every permission.
pub const MAX_PERMISSION_LENGTH: usize = 64;

/// What a permission lets a caller do to its resource.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    /// Returns data.
    Read,
    /// Creates or changes data.
    Write,
    /// Removes data.
    Delete,
    /// Reaches another person.
    Send,
    /// Costs money or credits.
    Spend,
    /// Loads an address that the caller chose, which can carry private text out.
    Fetch,
}

impl Action {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "read" => Some(Self::Read),
            "write" => Some(Self::Write),
            "delete" => Some(Self::Delete),
            "send" => Some(Self::Send),
            "spend" => Some(Self::Spend),
            "fetch" => Some(Self::Fetch),
            _ => None,
        }
    }
}

/// A permission of the product, such as `notes:read`.
///
/// The resource holds `a-z`, `0-9`, `.`, `_` and `-`. The action is one of [`Action`]. The same text
/// is the OAuth scope and the stored permission of an API token.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Permission(&'static str);

impl Permission {
    /// Names a permission. [`AccessTable::new`](super::AccessTable::new) refuses one that is not
    /// `<resource>:<action>`.
    #[must_use]
    pub const fn new(permission: &'static str) -> Self {
        Self(permission)
    }

    /// Returns the text of the permission.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        self.0
    }

    /// Returns the action, or `None` when the text is not `<resource>:<action>`.
    #[must_use]
    pub fn action(self) -> Option<Action> {
        action_of(self.0)
    }
}

impl fmt::Display for Permission {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.0)
    }
}

pub(crate) fn action_of(permission: &str) -> Option<Action> {
    let (resource, action) = permission.split_once(':')?;
    let named = !resource.is_empty()
        && permission.len() <= MAX_PERMISSION_LENGTH
        && resource
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-'));
    if named { Action::parse(action) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_permission_is_one_resource_and_one_known_action() {
        for (permission, action) in [
            ("notes:read", Action::Read),
            ("notes:write", Action::Write),
            ("notes:delete", Action::Delete),
            ("invites:send", Action::Send),
            ("credits:spend", Action::Spend),
            ("web-page.v2_x:fetch", Action::Fetch),
        ] {
            assert_eq!(Permission::new(permission).action(), Some(action));
            assert!(baukit_audit::Code::new(permission).is_ok());
        }
        for invalid in [
            "",
            "read",
            ":read",
            "notes:",
            "notes:nuke",
            "notes:Read",
            "Notes:read",
            "notes:read:all",
            "a:notes:read",
            "my notes:read",
            "n\u{f6}tes:read",
        ] {
            assert_eq!(Permission::new(invalid).action(), None, "{invalid}");
        }
    }

    #[test]
    fn the_longest_permission_fits_an_audit_code() {
        let fits = format!("{}:read", "n".repeat(MAX_PERMISSION_LENGTH - 5));
        assert_eq!(action_of(&fits), Some(Action::Read));
        assert!(baukit_audit::Code::new(&fits).is_ok());
        assert_eq!(action_of(&format!("n{fits}")), None);
    }
}
