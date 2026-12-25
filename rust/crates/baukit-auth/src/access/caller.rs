use std::collections::BTreeSet;

use baukit_audit::Via;

use super::Permission;
use crate::{Principal, client_grant::ClientGrant};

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
            return Self::agent(Some(Via::ApiToken(token.id)), &token.grants);
        }
        if principal.is_session() {
            return Self {
                via: Some(Via::Session),
                user: Rights::All,
                grant: Rights::All,
                token: Rights::All,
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
        }
    }

    fn agent(via: Option<Via>, permissions: &BTreeSet<String>) -> Self {
        Self {
            via,
            user: Rights::All,
            grant: Rights::Only(permissions.clone()),
            token: Rights::Only(permissions.clone()),
        }
    }

    /// Limits the caller to what the product lets this user do, for example by role.
    ///
    /// It never adds a right. Without this call only the grant and the token limit an agent, and the
    /// product checks the user itself.
    #[must_use]
    pub fn with_user_permissions<I, T>(mut self, permissions: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        self.user = Rights::Only(permissions.into_iter().map(Into::into).collect());
        self
    }

    /// Returns whether the user, the grant and the token all allow `permission`.
    #[must_use]
    pub fn may(&self, permission: Permission) -> bool {
        permitted(&self.user, &self.grant, &self.token, permission.as_str())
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

    fn api_token(grants: BTreeSet<String>) -> ApiToken {
        ApiToken {
            id: Uuid::from_u128(7),
            owner_id: Uuid::from_u128(8),
            name: "CLI".to_owned(),
            display_prefix: "bk_test".to_owned(),
            grants,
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
            created_at: Timestamp::UNIX_EPOCH,
            expires_at: Timestamp::MAX,
            last_used_at: None,
            revoked_at: None,
        }
    }

    proptest! {
        /// P-53: a caller may do exactly what the user, the grant and the token all allow, so never
        /// more than any of the three. An OAuth client with a stored grant is no session, and a
        /// principal that no verifier marked as one gets the rights of an agent.
        /// Guards: baukit_auth::access::caller::permitted
        /// Guards: baukit_auth::access::caller::Caller::from_principal
        /// Guards: baukit_auth::access::caller::Caller::from_client_grant
        /// Mutant: crates/baukit-auth/src/access/caller.rs: `user.hold(permission) && grant` -> `user.hold(permission) || grant`
        /// Mutant: crates/baukit-auth/src/access/caller.rs: `&& token.hold(permission)` -> `|| token.hold(permission)`
        /// Mutant: crates/baukit-auth/src/access/caller.rs: `if principal.is_session()` -> `if !principal.is_session()`
        /// Mutant: crates/baukit-auth/src/access/caller.rs: `Rights::Only(grant.permissions.clone())` -> `Rights::All`
        /// Mutant: crates/baukit-auth/src/access/caller.rs: `Rights::Only(principal.scopes().clone())` -> `Rights::All`
        #[test]
        fn a_caller_has_the_intersection_and_an_unknown_one_is_an_agent(
            user in rights(),
            grant in rights(),
            token in rights(),
            scopes in permissions(),
        ) {
            let caller = Caller {
                via: None,
                user: user.clone(),
                grant: grant.clone(),
                token: token.clone(),
            };
            let result = allowed(&caller);
            let (user, grant, token) = (as_set(&user), as_set(&grant), as_set(&token));
            let both: BTreeSet<_> = user.intersection(&grant).cloned().collect();
            let expected: BTreeSet<_> = both.intersection(&token).cloned().collect();
            prop_assert_eq!(&result, &expected);
            prop_assert!([&user, &grant, &token].iter().all(|wider| result.is_subset(wider)));

            let client = Caller::from_client_grant(
                &Principal::new("alice").with_scopes(token),
                &client_grant(grant),
            );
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
}
