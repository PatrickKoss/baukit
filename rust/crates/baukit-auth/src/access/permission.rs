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
    /// Returns the text of the action, as it stands in a [`Permission`].
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Delete => "delete",
            Self::Send => "send",
            Self::Spend => "spend",
            Self::Fetch => "fetch",
        }
    }

    /// Returns whether the user can make an agent ask before each use.
    #[must_use]
    pub const fn can_ask_first(self) -> bool {
        matches!(self, Self::Delete | Self::Send | Self::Spend)
    }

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
pub struct Permission {
    name: &'static str,
    on_by_default: bool,
    askable: bool,
    object_type: Option<&'static str>,
}

impl Permission {
    /// Names a permission. [`AccessTable::new`](super::AccessTable::new) refuses one that is not
    /// `<resource>:<action>`.
    #[must_use]
    pub const fn new(permission: &'static str) -> Self {
        Self {
            name: permission,
            on_by_default: false,
            askable: false,
            object_type: None,
        }
    }

    /// Marks a permission that a new agent asks for at its first contact.
    ///
    /// Mark only reads that are harmless for every user, so not health, finance or a journal. Only a
    /// [`Action::Read`] may carry the mark. [`AccessTable::new`](super::AccessTable::new) and the
    /// MCP router refuse any other action.
    #[must_use]
    pub const fn on_by_default(mut self) -> Self {
        self.on_by_default = true;
        self
    }

    /// Returns whether the permission carries the mark of [`on_by_default`](Self::on_by_default).
    #[must_use]
    pub const fn is_on_by_default(self) -> bool {
        self.on_by_default
    }

    /// Marks a permission for which the user can say "ask me first".
    ///
    /// An agent then cannot use it on its own. Its request is stored as a
    /// [pending action](crate::pending_action) that waits for the user. Only [`Action::Delete`],
    /// [`Action::Send`] and [`Action::Spend`] may carry the mark. Give each route that needs the
    /// permission the rule [`Access::AsksFirst`](super::Access::AsksFirst), because every other route
    /// refuses an agent that has to ask.
    #[must_use]
    pub const fn askable(mut self) -> Self {
        self.askable = true;
        self
    }

    /// Returns whether the permission carries the mark of [`askable`](Self::askable).
    #[must_use]
    pub const fn is_askable(self) -> bool {
        self.askable
    }

    /// Names the type of the objects that can narrow the permission, such as `notebook` for
    /// `notes:read`.
    ///
    /// A user can then limit a credential to chosen objects of that type, see
    /// [`ChosenObjects`](super::ChosenObjects). Name the container of the data, or the data itself when
    /// it has none. A permission has at most one type.
    ///
    /// The type follows the rules for the resource of a permission.
    #[must_use]
    pub const fn within(mut self, object_type: &'static str) -> Self {
        self.object_type = Some(object_type);
        self
    }

    /// Returns the type that [`within`](Self::within) named.
    #[must_use]
    pub const fn object_type(self) -> Option<&'static str> {
        self.object_type
    }

    /// Returns the text of the permission.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        self.name
    }

    /// Returns the action, or `None` when the text is not `<resource>:<action>`.
    #[must_use]
    pub fn action(self) -> Option<Action> {
        action_of(self.name)
    }
}

impl fmt::Display for Permission {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name)
    }
}

pub(crate) fn action_of(permission: &str) -> Option<Action> {
    let (resource, action) = permission.split_once(':')?;
    if permission.len() <= MAX_PERMISSION_LENGTH && is_resource_name(resource) {
        Action::parse(action)
    } else {
        None
    }
}

pub(super) fn is_resource_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_PERMISSION_LENGTH
        && name
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-'))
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
            assert!(permission.ends_with(&format!(":{}", action.as_str())));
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
