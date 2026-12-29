//! Which permissions of an agent need the approval of the user for each use.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

use axum::{
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use baukit_http::ApiError;
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};

use crate::{access::Permission, client_grant::ManageUrl};

/// Error code of a request that an agent may only make after it asked the user, on a route that cannot
/// ask.
pub const MUST_ASK_FIRST_CODE: &str = "must_ask_first";

/// Which kind of credential starts with "ask me first" on every askable permission that the user
/// allows it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AskFirstDefaults {
    /// Connected OAuth clients, such as AI assistants.
    pub client_grants: bool,
    /// API tokens. A script has nobody who waits for the approval.
    pub api_tokens: bool,
}

/// What a credential starts with when the user does not choose.
pub const ASK_FIRST_DEFAULTS: AskFirstDefaults = AskFirstDefaults {
    client_grants: true,
    api_tokens: false,
};

/// What a change of a grant does with the permissions for which its client has to ask the user first.
///
/// In a request it is the field's value: a list sets them, and a missing field, with
/// `#[serde(default)]`, or `null` is [`keep`](Self::keep). So a client that does not know the field
/// takes no question away.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AskFirstChange {
    chosen: Option<BTreeSet<String>>,
    added: BTreeSet<String>,
}

impl AskFirstChange {
    /// Keeps the choice for each permission that the grant already has. A permission that this change
    /// adds starts as [`ASK_FIRST_DEFAULTS`] says.
    #[must_use]
    pub fn keep() -> Self {
        Self::default()
    }

    /// Asks for exactly these permissions. Each has to be one that the change allows and that is
    /// [`askable`](Permission::askable).
    #[must_use]
    pub fn set<I, T>(permissions: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        Self {
            chosen: Some(permissions.into_iter().map(Into::into).collect()),
            added: BTreeSet::new(),
        }
    }

    /// Returns the permissions that the user chose, or `None` for [`keep`](Self::keep).
    #[must_use]
    pub const fn chosen(&self) -> Option<&BTreeSet<String>> {
        self.chosen.as_ref()
    }

    /// Returns the permissions that ask first when the change adds them. The service fills it.
    #[must_use]
    pub const fn added(&self) -> &BTreeSet<String> {
        &self.added
    }

    /// The permissions that ask first after a change to `permissions` of a grant that had
    /// `stored_permissions`, of which `stored_ask_first` asked.
    #[must_use]
    pub fn applied_to(
        &self,
        permissions: &BTreeSet<String>,
        stored_permissions: &BTreeSet<String>,
        stored_ask_first: &BTreeSet<String>,
    ) -> BTreeSet<String> {
        if let Some(chosen) = &self.chosen {
            return chosen.clone();
        }
        permissions
            .iter()
            .filter(|permission| {
                if stored_permissions.contains(*permission) {
                    stored_ask_first.contains(*permission)
                } else {
                    self.added.contains(*permission)
                }
            })
            .cloned()
            .collect()
    }

    /// Sets the permissions that ask first when the change adds them.
    #[must_use]
    pub fn with_added(mut self, added: BTreeSet<String>) -> Self {
        self.added = added;
        self
    }
}

impl<'de> Deserialize<'de> for AskFirstChange {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self {
            chosen: Option::deserialize(deserializer)?,
            added: BTreeSet::new(),
        })
    }
}

/// The permissions of a product for which the user can say "ask me first".
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Askable(BTreeSet<String>);

impl Askable {
    pub(crate) fn new(permissions: &[Permission]) -> Self {
        Self(
            permissions
                .iter()
                .filter(|permission| {
                    permission.is_askable()
                        && permission
                            .action()
                            .is_some_and(crate::access::Action::can_ask_first)
                })
                .map(|permission| permission.as_str().to_owned())
                .collect(),
        )
    }

    /// The permissions that ask when the user made no choice.
    pub(crate) fn started(&self, is_on: bool, permissions: &BTreeSet<String>) -> BTreeSet<String> {
        if is_on {
            self.0.intersection(permissions).cloned().collect()
        } else {
            BTreeSet::new()
        }
    }

    /// Returns whether a user who allows `permissions` can choose to be asked for `chosen`.
    pub(crate) fn allow(&self, chosen: &BTreeSet<String>, permissions: &BTreeSet<String>) -> bool {
        chosen.is_subset(&self.0) && chosen.is_subset(permissions)
    }
}

/// An agent may use a permission only after the user approved it, and this request cannot ask.
///
/// Either the route does not support questions, or the user turned them on while the request ran.
/// As a response it is `403 must_ask_first`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MustAskFirst {
    permissions: Vec<String>,
    manage_url: Option<ManageUrl>,
}

impl MustAskFirst {
    pub(crate) const fn new(permissions: Vec<String>, manage_url: Option<ManageUrl>) -> Self {
        Self {
            permissions,
            manage_url,
        }
    }

    #[cfg(feature = "sqlx-postgres")]
    pub(crate) fn with_manage_url(mut self, manage_url: Option<ManageUrl>) -> Self {
        self.manage_url = manage_url;
        self
    }

    /// Returns the needed permissions that the user wants to be asked for.
    #[must_use]
    pub fn permissions(&self) -> &[String] {
        &self.permissions
    }

    /// Returns the settings page, if [`GrantCheck`](crate::client_grant::GrantCheck) made the caller.
    #[must_use]
    pub const fn manage_url(&self) -> Option<&ManageUrl> {
        self.manage_url.as_ref()
    }

    /// Returns the denial as the `details` of an error answer: `permissions` and `manageUrl`.
    #[must_use]
    pub fn details(&self) -> BTreeMap<String, Value> {
        let mut details = BTreeMap::from([("permissions".to_owned(), json!(self.permissions))]);
        if let Some(url) = &self.manage_url {
            details.insert("manageUrl".to_owned(), json!(url.as_str()));
        }
        details
    }
}

impl fmt::Display for MustAskFirst {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "This connection has to ask the user before it uses {}, and this request did not ask.",
            self.permissions.join(", ")
        )
    }
}

impl std::error::Error for MustAskFirst {}

impl From<MustAskFirst> for ApiError {
    fn from(denial: MustAskFirst) -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            MUST_ASK_FIRST_CODE,
            denial.to_string(),
        )
        .with_details(denial.details())
        .with_header(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))
    }
}

impl IntoResponse for MustAskFirst {
    fn into_response(self) -> Response {
        ApiError::from(self).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(permissions: &[&str]) -> BTreeSet<String> {
        permissions.iter().map(|&text| text.to_owned()).collect()
    }

    fn askable() -> Askable {
        Askable::new(&[
            Permission::new("notes:read"),
            Permission::new("notes:write").askable(),
            Permission::new("notes:delete").askable(),
            Permission::new("invites:send").askable(),
            Permission::new("credits:spend"),
        ])
    }

    #[test]
    fn a_grant_that_the_user_widens_asks_only_for_what_is_new() {
        let wanted = set(&["notes:delete", "invites:send", "credits:spend"]);
        let started = askable().started(true, &wanted);
        assert_eq!(started, set(&["notes:delete", "invites:send"]));
        assert_eq!(askable().started(false, &wanted), BTreeSet::new());

        let keep = AskFirstChange::keep().with_added(started);
        let stored = set(&["notes:delete"]);
        assert_eq!(
            keep.applied_to(&wanted, &stored, &BTreeSet::new()),
            set(&["invites:send"]),
            "the user had turned the question off for notes:delete"
        );
        assert_eq!(
            keep.applied_to(&set(&["notes:read"]), &stored, &stored),
            BTreeSet::new(),
            "a permission that went away asks nothing"
        );
    }

    #[test]
    fn the_user_can_choose_only_askable_permissions_that_the_grant_has() {
        let permissions = set(&["notes:read", "notes:write", "notes:delete"]);
        for (chosen, allowed) in [
            (&[] as &[&str], true),
            (&["notes:delete"], true),
            (&["notes:read"], false),
            (&["notes:write"], false),
            (&["invites:send"], false),
        ] {
            assert_eq!(
                askable().allow(&set(chosen), &permissions),
                allowed,
                "{chosen:?}"
            );
        }
    }

    #[test]
    fn a_request_without_the_field_keeps_the_choice() -> Result<(), serde_json::Error> {
        #[derive(Deserialize)]
        struct Request {
            #[serde(default)]
            ask_first: AskFirstChange,
        }
        for (body, chosen) in [
            (json!({}), None),
            (json!({"ask_first": null}), None),
            (json!({"ask_first": []}), Some(set(&[]))),
            (
                json!({"ask_first": ["notes:delete"]}),
                Some(set(&["notes:delete"])),
            ),
        ] {
            let request: Request = serde_json::from_value(body)?;
            assert_eq!(request.ask_first.chosen(), chosen.as_ref());
        }
        Ok(())
    }
}
