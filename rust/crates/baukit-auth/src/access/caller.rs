use std::collections::BTreeSet;

use baukit_audit::Via;

use super::{ChosenObjects, NeededPermissions, Permission, Selection};
use crate::{
    Principal,
    ask_first::MustAskFirst,
    chosen_objects::SelectionUnsupported,
    client_grant::{ClientGrant, GrantRequired, ManageUrl},
};

#[derive(Clone, Debug, Eq, PartialEq)]
enum Rights {
    All,
    Only(BTreeSet<String>),
}

impl Rights {
    fn hold(&self, permission: &str) -> bool {
        match self {
            Self::All => true,
            Self::Only(permissions) => permissions.contains(permission),
        }
    }

    fn limit_to<I, T>(&mut self, permissions: I)
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        let limit: BTreeSet<String> = permissions.into_iter().map(Into::into).collect();
        match self {
            Self::All => *self = Self::Only(limit),
            Self::Only(held) => held.retain(|permission| limit.contains(permission)),
        }
    }
}

fn permitted(user: &Rights, grant: &Rights, token: &Rights, permission: &str) -> bool {
    user.hold(permission) && grant.hold(permission) && token.hold(permission)
}

/// Who sent a request and what it may do at most.
///
/// [`enforce_access`](super::enforce_access) puts it into the request extensions, so a handler reads
/// it with `Extension<Caller>`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Caller {
    via: Option<Via>,
    user: Rights,
    grant: Rights,
    token: Rights,
    ask_first: BTreeSet<String>,
    chosen: ChosenObjects,
    needed: Option<NeededPermissions>,
    has_stored_credential: bool,
    is_approved: bool,
    manage_url: Option<ManageUrl>,
}

impl Caller {
    /// Reads the caller from a verified principal.
    ///
    /// A session keeps every right of the user. An API token has its stored permissions. Any other
    /// principal is an agent with the OAuth scopes of its token, so one without scopes may do
    /// nothing.
    ///
    /// It reads no stored grant. Use
    /// [`ClientGrantService::caller`](crate::client_grant::ClientGrantService::caller) where OAuth
    /// clients connect, so that the user can limit and revoke each of them.
    #[must_use]
    pub fn from_principal(principal: &Principal) -> Self {
        if let Some(token) = principal.api_token() {
            return Self {
                ask_first: token.ask_first.clone(),
                chosen: token.resources.clone(),
                has_stored_credential: principal.api_token_is_stored(),
                ..Self::agent(Some(Via::ApiToken(token.id)), &token.grants)
            };
        }
        if principal.is_session() {
            return Self {
                via: Some(Via::Session),
                user: Rights::All,
                grant: Rights::All,
                token: Rights::All,
                ask_first: BTreeSet::new(),
                chosen: ChosenObjects::default(),
                needed: None,
                has_stored_credential: false,
                is_approved: false,
                manage_url: None,
            };
        }
        Self::agent(None, principal.scopes())
    }

    pub(crate) fn from_client_grant(principal: &Principal, grant: &ClientGrant) -> Self {
        Self {
            via: Some(Via::OauthClient(grant.id)),
            user: Rights::All,
            grant: Rights::Only(grant.permissions.clone()),
            token: Rights::Only(principal.scopes().clone()),
            ask_first: grant.ask_first.clone(),
            chosen: grant.resources.clone(),
            needed: None,
            has_stored_credential: true,
            is_approved: false,
            manage_url: None,
        }
    }

    fn agent(via: Option<Via>, permissions: &BTreeSet<String>) -> Self {
        Self {
            via,
            user: Rights::All,
            grant: Rights::Only(permissions.clone()),
            token: Rights::Only(permissions.clone()),
            ask_first: BTreeSet::new(),
            chosen: ChosenObjects::default(),
            needed: None,
            has_stored_credential: false,
            is_approved: false,
            manage_url: None,
        }
    }

    /// The agent `via` while it runs an action that `approver` approved. It may do nothing else, and
    /// nothing that the user may not do at that moment.
    #[cfg(feature = "sqlx-postgres")]
    pub(crate) fn approved(via: Via, permissions: &BTreeSet<String>, approver: &Self) -> Self {
        Self {
            user: approver.user.clone(),
            needed: NeededPermissions::of_names(permissions.iter().cloned()),
            has_stored_credential: true,
            is_approved: true,
            ..Self::agent(Some(via), permissions)
        }
    }

    #[cfg(feature = "sqlx-postgres")]
    pub(crate) const fn is_approved(&self) -> bool {
        self.is_approved
    }

    /// Whether the tables of this crate hold the credential, so that a store can read it again.
    pub(crate) const fn has_stored_credential(&self) -> bool {
        self.has_stored_credential
    }

    pub(crate) fn with_manage_url(mut self, manage_url: ManageUrl) -> Self {
        self.manage_url = Some(manage_url);
        self
    }

    /// Limits the caller to what the product lets this user do, for example by role.
    ///
    /// It never adds a right, also when an earlier call set a limit. Without this call only the
    /// grant and the token limit an agent, and the product checks the user itself.
    #[must_use]
    pub fn with_user_permissions<I, T>(mut self, permissions: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        self.user.limit_to(permissions);
        self
    }

    /// Limits the caller to what a policy leaves of its token, for example after introspection.
    ///
    /// It never adds a right. A permission that only this limit takes away counts as one that the
    /// token lacks, so [`grant_required`](Self::grant_required) does not name it.
    #[must_use]
    pub fn with_token_permissions<I, T>(mut self, permissions: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        self.token.limit_to(permissions);
        self
    }

    /// Remembers the permissions of the rule that let this caller in.
    ///
    /// [`enforce_access`](super::enforce_access) and the MCP router call it. Call it only in a
    /// dispatcher of your own, with the permissions of the matched rule. It gives no right.
    #[must_use]
    pub fn with_needed(mut self, needed: &[Permission]) -> Self {
        self.needed = NeededPermissions::of_rule(needed);
        self
    }

    /// Returns the permissions that the matched rule needs from an agent, to store with a job that this
    /// request starts.
    ///
    /// `None` when no rule was matched, or when the rule names no permission, as
    /// [`Access::Public`](super::Access::Public) and
    /// [`Access::SessionOnly`](super::Access::SessionOnly). Do not start a job for an agent then. An
    /// approved [pending action](crate::pending_action) returns the permissions of the action.
    #[must_use]
    pub const fn needed(&self) -> Option<&NeededPermissions> {
        self.needed.as_ref()
    }

    /// Returns whether the user, the grant and the token all allow `permission`.
    #[must_use]
    pub fn may(&self, permission: Permission) -> bool {
        self.may_use(permission.as_str())
    }

    /// Like [`may`](Self::may), for the text of a permission, such as an OAuth scope.
    #[must_use]
    pub fn may_use(&self, permission: &str) -> bool {
        permitted(&self.user, &self.grant, &self.token, permission)
    }

    /// Returns the denial for `needed` when the stored grant of an OAuth client lacks one of them.
    ///
    /// It returns `None` for every other caller, and when the user may not use a permission either,
    /// because the settings page does not help then. A permission that only the token lacks gives
    /// `None` too: there the client asks for a wider token.
    #[must_use]
    pub fn grant_required(&self, needed: &[Permission]) -> Option<GrantRequired> {
        if !matches!(self.via, Some(Via::OauthClient(_)))
            || !needed.iter().all(|needed| self.user.hold(needed.as_str()))
        {
            return None;
        }
        let missing: Vec<_> = needed
            .iter()
            .map(|needed| needed.as_str())
            .filter(|needed| !self.grant.hold(needed))
            .map(str::to_owned)
            .collect();
        (!missing.is_empty()).then(|| GrantRequired::new(missing, self.manage_url.clone()))
    }

    /// Returns whether the user wants to approve each use of `permission`.
    ///
    /// A handler whose route has the rule [`Access::AsksFirst`](super::Access::AsksFirst) then stores a
    /// [pending action](crate::pending_action) and does not run the request. A session never asks.
    #[must_use]
    pub fn asks_first(&self, permission: Permission) -> bool {
        self.ask_first.contains(permission.as_str())
    }

    /// Returns the denial for a request that needs `needed` and cannot ask the user, when the caller
    /// has to ask for one of them.
    #[must_use]
    pub fn must_ask_first(&self, needed: &[Permission]) -> Option<MustAskFirst> {
        let asks: Vec<_> = needed
            .iter()
            .filter(|needed| self.asks_first(**needed))
            .map(|needed| needed.as_str().to_owned())
            .collect();
        (!asks.is_empty()).then(|| MustAskFirst::new(asks, self.manage_url.clone()))
    }

    /// Returns the objects for which this caller may use `permission`. Pass it to the repository, which
    /// filters by it.
    ///
    /// It is [`Selection::EVERY`] for a session and for a credential that the user did not limit to
    /// objects. It is empty when the caller is limited to objects of another type. Ask
    /// [`may`](Self::may) for the permission itself, or let the rule of the route do that.
    #[must_use]
    pub fn selection(&self, permission: Permission) -> Selection<'_> {
        self.chosen
            .selection(permission)
            .unwrap_or(Selection::only(&[]))
    }

    /// Returns the denial for a request that needs `needed`, when the caller is limited to objects and
    /// the route cannot serve it.
    ///
    /// `applies_selection` says that the route filters by the [`selection`](Self::selection), like
    /// [`Access::applies_selection`](super::Access::applies_selection).
    #[must_use]
    pub fn selection_unsupported(
        &self,
        needed: &[Permission],
        applies_selection: bool,
    ) -> Option<SelectionUnsupported> {
        let closed: Vec<_> = needed
            .iter()
            .filter(|needed| !self.chosen.supports(**needed, applies_selection))
            .map(|needed| needed.as_str().to_owned())
            .collect();
        (!closed.is_empty()).then(|| SelectionUnsupported::new(closed, self.manage_url.clone()))
    }

    pub(crate) const fn manage_url(&self) -> Option<&ManageUrl> {
        self.manage_url.as_ref()
    }

    /// Returns whether this is the user's own session.
    #[must_use]
    pub fn is_session(&self) -> bool {
        self.via == Some(Via::Session)
    }

    /// Returns the credential for an audit or activity entry.
    ///
    /// An OAuth client has one when
    /// [`ClientGrantService::caller`](crate::client_grant::ClientGrantService::caller) read its grant.
    /// Without a stored grant this returns `None`.
    #[must_use]
    pub const fn via(&self) -> Option<Via> {
        self.via
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use jiff::Timestamp;
    use proptest::prelude::*;
    use uuid::Uuid;

    use super::*;
    use crate::ApiToken;

    const UNIVERSE: [&str; 6] = [
        "notes:read",
        "notes:write",
        "notes:delete",
        "invites:send",
        "credits:spend",
        "pages:fetch",
    ];

    fn universe() -> BTreeSet<String> {
        UNIVERSE.map(str::to_owned).into()
    }

    fn permissions() -> impl Strategy<Value = BTreeSet<String>> {
        prop::sample::subsequence(UNIVERSE.to_vec(), 0..=UNIVERSE.len())
            .prop_map(|chosen| chosen.into_iter().map(str::to_owned).collect())
    }

    fn rights() -> impl Strategy<Value = Rights> {
        prop_oneof![1 => Just(Rights::All), 4 => permissions().prop_map(Rights::Only)]
    }

    fn as_set(rights: &Rights) -> BTreeSet<String> {
        match rights {
            Rights::All => universe(),
            Rights::Only(permissions) => permissions.clone(),
        }
    }

    fn allowed(caller: &Caller) -> BTreeSet<String> {
        UNIVERSE
            .into_iter()
            .filter(|permission| caller.may(Permission::new(permission)))
            .map(str::to_owned)
            .collect()
    }

    const OBJECTS: u128 = 3;

    /// Up to two of three notebooks, and sometimes a folder that no permission is within.
    fn chosen_objects() -> impl Strategy<Value = ChosenObjects> {
        let notebooks = prop::sample::subsequence((0..OBJECTS).collect::<Vec<_>>(), 0..=2);
        (notebooks, any::<bool>()).prop_map(|(notebooks, has_folder)| {
            let mut by_type = BTreeMap::new();
            if !notebooks.is_empty() {
                let ids = notebooks.into_iter().map(Uuid::from_u128).collect();
                by_type.insert("notebook".to_owned(), ids);
            }
            if has_folder {
                by_type.insert("folder".to_owned(), vec![Uuid::from_u128(0)]);
            }
            ChosenObjects::new(by_type).expect("chosen objects")
        })
    }

    fn reaches_only_what_is_chosen(
        caller: &Caller,
        allowed: &BTreeSet<String>,
        chosen: &ChosenObjects,
    ) -> Result<(), TestCaseError> {
        for permission in UNIVERSE.map(Permission::new) {
            let typed = permission.within("notebook");
            for (permission, notebooks) in [
                (typed, chosen.by_type().get("notebook")),
                (permission, None),
            ] {
                for (selects, object) in [false, true]
                    .into_iter()
                    .flat_map(|selects| (0..OBJECTS).map(move |object| (selects, object)))
                {
                    let object = Uuid::from_u128(object);
                    let is_open = caller
                        .selection_unsupported(&[permission], selects)
                        .is_none();
                    let is_selected = caller.selection(permission).allows(object);
                    let is_chosen = notebooks.is_some_and(|ids| ids.contains(&object));
                    prop_assert_eq!(is_selected, chosen.is_empty() || is_chosen);
                    prop_assert_eq!(
                        caller.may(permission) && is_open && is_selected,
                        allowed.contains(permission.as_str())
                            && (chosen.is_empty() || (selects && is_chosen))
                    );
                }
            }
        }
        Ok(())
    }

    fn api_token(grants: BTreeSet<String>) -> ApiToken {
        ApiToken {
            id: Uuid::from_u128(7),
            owner_id: Uuid::from_u128(8),
            name: "CLI".to_owned(),
            display_prefix: "bk_test".to_owned(),
            grants,
            ask_first: BTreeSet::new(),
            write_limit_per_day: None,
            spend_limit_per_day: None,
            resources: crate::access::ChosenObjects::default(),
            created_at: Timestamp::UNIX_EPOCH,
            expires_at: None,
            last_used_at: None,
            revoked_at: None,
        }
    }

    fn client_grant(permissions: BTreeSet<String>) -> ClientGrant {
        ClientGrant {
            id: Uuid::from_u128(9),
            owner_id: Uuid::from_u128(8),
            issuer: "https://id.example".to_owned(),
            client_id: "assistant".to_owned(),
            label: None,
            permissions,
            ask_first: BTreeSet::new(),
            write_limit_per_day: None,
            spend_limit_per_day: None,
            resources: crate::access::ChosenObjects::default(),
            created_at: Timestamp::UNIX_EPOCH,
            expires_at: Timestamp::MAX,
            last_used_at: None,
            revoked_at: None,
        }
    }

    proptest! {
        /// P-53: a caller may do exactly what the user, the grant and the token all allow, so never
        /// more than any of the three. A limit on the user or the token only takes rights away. An OAuth
        /// client with a stored grant is no session, and a principal that no verifier marked as one gets
        /// the rights of an agent. A caller with chosen objects reaches one of them with a permission of
        /// its type on a route that selects, and nothing else.
        /// Guards: baukit_auth::access::caller::permitted
        /// Guards: baukit_auth::access::caller::Rights::limit_to
        /// Guards: baukit_auth::access::caller::Caller::from_principal
        /// Guards: baukit_auth::access::caller::Caller::from_client_grant
        /// Guards: baukit_auth::access::caller::Caller::selection
        /// Guards: baukit_auth::access::caller::Caller::selection_unsupported
        /// Mutant: crates/baukit-auth/src/access/caller.rs: `.unwrap_or(Selection::only(&[]))` -> `.unwrap_or(Selection::EVERY)`
        /// Mutant: crates/baukit-auth/src/access/caller.rs: `supports(**needed, applies_selection)` -> `supports(**needed, true)`
        /// Mutant: crates/baukit-auth/src/access/caller.rs: `chosen: grant.resources.clone(),` -> `chosen: ChosenObjects::default(),`
        /// Mutant: crates/baukit-auth/src/access/caller.rs: `user.hold(permission) && grant` -> `user.hold(permission) || grant`
        /// Mutant: crates/baukit-auth/src/access/caller.rs: `&& token.hold(permission)` -> `|| token.hold(permission)`
        /// Mutant: crates/baukit-auth/src/access/caller.rs: `if principal.is_session()` -> `if !principal.is_session()`
        /// Mutant: crates/baukit-auth/src/access/caller.rs: `Rights::Only(grant.permissions.clone())` -> `Rights::All`
        /// Mutant: crates/baukit-auth/src/access/caller.rs: `Rights::Only(principal.scopes().clone())` -> `Rights::All`
        /// Mutant: crates/baukit-auth/src/access/caller.rs: `held.retain(|permission| limit.contains(permission))` -> `*held = limit`
        #[test]
        fn a_caller_has_the_intersection_and_an_unknown_one_is_an_agent(
            user in rights(),
            grant in rights(),
            token in rights(),
            scopes in permissions(),
            limit in permissions(),
            chosen in chosen_objects(),
        ) {
            let caller = Caller {
                via: None,
                user: user.clone(),
                grant: grant.clone(),
                token: token.clone(),
                ask_first: BTreeSet::new(),
                chosen: chosen.clone(),
                needed: None,
                has_stored_credential: false,
                is_approved: false,
                manage_url: None,
            };
            let result = allowed(&caller);
            reaches_only_what_is_chosen(&caller, &result, &chosen)?;
            let (user, grant, token) = (as_set(&user), as_set(&grant), as_set(&token));
            let both: BTreeSet<_> = user.intersection(&grant).cloned().collect();
            let expected: BTreeSet<_> = both.intersection(&token).cloned().collect();
            prop_assert_eq!(&result, &expected);
            prop_assert!([&user, &grant, &token].iter().all(|wider| result.is_subset(wider)));
            let limited: BTreeSet<_> = result.intersection(&limit).cloned().collect();
            for twice in [
                caller.clone().with_user_permissions(limit.clone()),
                caller.with_token_permissions(limit),
            ] {
                prop_assert_eq!(&allowed(&twice.clone().with_user_permissions(universe())), &limited);
                prop_assert_eq!(&allowed(&twice.with_token_permissions(universe())), &limited);
            }

            let client = Caller::from_client_grant(
                &Principal::new("alice").with_scopes(token),
                &ClientGrant { resources: chosen.clone(), ..client_grant(grant) },
            );
            reaches_only_what_is_chosen(&client, &allowed(&client), &chosen)?;
            prop_assert!(!client.is_session());
            prop_assert_eq!(client.via(), Some(Via::OauthClient(Uuid::from_u128(9))));
            prop_assert_eq!(allowed(&client.with_user_permissions(user.clone())), result);

            let unknown = Principal::new("alice").with_scopes(scopes.clone());
            let agent = Caller::from_principal(&unknown);
            prop_assert!(!agent.is_session());
            prop_assert_eq!(agent.via(), None);
            prop_assert_eq!(&allowed(&agent), &scopes);
            let limited: BTreeSet<_> = scopes.intersection(&user).cloned().collect();
            prop_assert_eq!(allowed(&agent.with_user_permissions(user)), limited);
        }
    }

    #[test]
    fn a_session_keeps_the_rights_of_the_user() {
        let session = Caller::from_principal(&Principal::new("alice").with_session());
        assert!(session.is_session());
        assert_eq!(session.via(), Some(Via::Session));
        assert_eq!(allowed(&session), universe());

        let limited = session.with_user_permissions(["notes:read"]);
        assert!(limited.is_session());
        assert_eq!(allowed(&limited), BTreeSet::from(["notes:read".to_owned()]));
    }

    #[cfg(feature = "sqlx-postgres")]
    #[test]
    fn an_approved_action_may_do_what_it_names_and_the_user_still_may() {
        let session = Caller::from_principal(&Principal::new("alice").with_session());
        let asked = BTreeSet::from(["notes:delete".to_owned(), "invites:send".to_owned()]);
        let via = Via::ApiToken(Uuid::from_u128(7));
        let free = Caller::approved(via, &asked, &session);
        assert_eq!(allowed(&free), asked);
        assert!(!free.is_session());
        assert_eq!(free.via(), Some(via));

        let member = session.with_user_permissions(["notes:read", "invites:send"]);
        assert_eq!(
            allowed(&Caller::approved(via, &asked, &member)),
            BTreeSet::from(["invites:send".to_owned()])
        );
    }

    #[test]
    fn only_a_permission_that_the_stored_grant_lacks_needs_a_grant() {
        let of = |permissions: &[&str]| -> BTreeSet<String> {
            permissions.iter().copied().map(str::to_owned).collect()
        };
        let missing = |caller: &Caller, needed: &[Permission]| {
            caller
                .grant_required(needed)
                .map(|denial| denial.missing().to_vec())
        };
        let read = Permission::new("notes:read");
        let write = Permission::new("notes:write");
        let delete = Permission::new("notes:delete");
        let client = Caller::from_client_grant(
            &Principal::new("alice").with_scopes(["notes:read", "notes:delete"]),
            &client_grant(of(&["notes:read", "notes:write"])),
        );
        assert_eq!(missing(&client, &[read]), None);
        assert_eq!(missing(&client, &[write]), None);
        assert!(!client.may(write));
        assert_eq!(
            missing(&client, &[read, write, delete]),
            Some(vec!["notes:delete".to_owned()])
        );
        let introspected = client.clone().with_token_permissions(["notes:delete"]);
        assert!(!introspected.may(read));
        assert_eq!(missing(&introspected, &[read]), None);
        assert_eq!(
            missing(&introspected, &[read, delete]),
            Some(vec!["notes:delete".to_owned()])
        );
        let reader = client.with_user_permissions(["notes:read"]);
        assert_eq!(missing(&reader, &[delete]), None);

        let token = Principal::from_api_token("alice", api_token(of(&["notes:read"])));
        let scoped = Principal::new("alice").with_scopes(["notes:read"]);
        for principal in [token, scoped] {
            let caller = Caller::from_principal(&principal);
            assert!(!caller.may(delete));
            assert_eq!(missing(&caller, &[delete]), None);
        }
    }

    #[test]
    fn an_api_token_is_an_agent_with_its_stored_permissions() {
        let grants = BTreeSet::from(["notes:read".to_owned()]);
        let principal = Principal::from_api_token("alice", api_token(grants.clone()));
        for principal in [principal.clone(), principal.with_session()] {
            let caller = Caller::from_principal(&principal);
            assert!(!caller.is_session());
            assert_eq!(caller.via(), Some(Via::ApiToken(Uuid::from_u128(7))));
            assert_eq!(allowed(&caller), grants);
        }
    }

    #[test]
    fn must_ask_first_names_only_needed_permissions_that_require_asking() {
        let read = Permission::new("notes:read");
        let write = Permission::new("notes:write");
        let delete = Permission::new("notes:delete");
        let url = ManageUrl::new("https://app.example/settings/connections").expect("manage url");

        let session = Caller::from_principal(&Principal::new("alice").with_session());
        assert!(!session.asks_first(delete));
        assert_eq!(session.must_ask_first(&[read, delete]), None);

        let token = ApiToken {
            ask_first: BTreeSet::from(["notes:delete".to_owned()]),
            ..api_token(BTreeSet::from([
                "notes:read".to_owned(),
                "notes:delete".to_owned(),
            ]))
        };
        let token_caller = Caller::from_principal(&Principal::from_api_token("alice", token));
        assert!(!token_caller.asks_first(read));
        assert!(token_caller.asks_first(delete));
        assert_eq!(token_caller.must_ask_first(&[]), None);
        assert_eq!(token_caller.must_ask_first(&[read]), None);
        let denial = token_caller
            .must_ask_first(&[read, delete])
            .expect("delete requires asking");
        assert_eq!(denial.permissions(), ["notes:delete"]);
        assert_eq!(denial.manage_url(), None);

        let grant = ClientGrant {
            ask_first: BTreeSet::from(["notes:write".to_owned(), "notes:delete".to_owned()]),
            ..client_grant(BTreeSet::from([
                "notes:read".to_owned(),
                "notes:write".to_owned(),
                "notes:delete".to_owned(),
            ]))
        };
        let client_caller = Caller::from_client_grant(
            &Principal::new("alice").with_scopes(["notes:read", "notes:write", "notes:delete"]),
            &grant,
        )
        .with_manage_url(url.clone());
        assert_eq!(client_caller.must_ask_first(&[read]), None);
        let denial = client_caller
            .must_ask_first(&[read, write, delete])
            .expect("write and delete require asking");
        assert_eq!(denial.permissions(), ["notes:write", "notes:delete"]);
        assert_eq!(denial.manage_url(), Some(&url));
    }

    #[test]
    fn manage_url_and_needed_reflect_what_was_attached() {
        let url = ManageUrl::new("https://app.example/settings/connections").expect("manage url");
        let read = Permission::new("notes:read");
        let caller = Caller::from_principal(&Principal::new("alice").with_session());
        assert_eq!(caller.manage_url(), None);
        assert_eq!(caller.needed(), None);
        assert!(!caller.has_stored_credential());

        let with_url = caller.with_manage_url(url.clone());
        assert_eq!(with_url.manage_url(), Some(&url));

        let with_needed = with_url.with_needed(&[read]);
        assert_eq!(
            with_needed
                .needed()
                .map(|needed| needed.iter().collect::<Vec<_>>()),
            Some(vec!["notes:read"])
        );
        assert_eq!(with_needed.with_needed(&[]).needed(), None);

        let client = Caller::from_client_grant(
            &Principal::new("alice").with_scopes(["notes:read"]),
            &client_grant(BTreeSet::from(["notes:read".to_owned()])),
        );
        assert!(client.has_stored_credential());
    }
}
