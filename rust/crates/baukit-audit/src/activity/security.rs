use std::num::NonZeroU32;

use uuid::Uuid;

use super::{ActivityAction, ActivityActor, FeedOwner, NewActivity};
use crate::{
    AuditAction, ChangedClientGrant, ChangedConsent, ConfidentialRead, ConsentChange, GrantChange,
    Outcome, RoleChange, Via,
};

/// A security event that the affected user may see in the feed of the account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecurityActivity {
    Login,
    Role(RoleChange),
    ApiTokenCreated,
    ApiTokenRevoked,
    ClientGrant(GrantChange),
    DataExported,
    Consent(ConsentChange),
    /// Support opened data of the account.
    DataOpened,
}

impl SecurityActivity {
    /// Every value, for a product that needs a label for each code.
    pub const ALL: [Self; 13] = [
        Self::Login,
        Self::Role(RoleChange::Granted),
        Self::Role(RoleChange::Revoked),
        Self::ApiTokenCreated,
        Self::ApiTokenRevoked,
        Self::ClientGrant(GrantChange::Created),
        Self::ClientGrant(GrantChange::Changed),
        Self::ClientGrant(GrantChange::Revoked),
        Self::ClientGrant(GrantChange::Reconnected),
        Self::DataExported,
        Self::Consent(ConsentChange::Granted),
        Self::Consent(ConsentChange::Withdrawn),
        Self::DataOpened,
    ];
}

impl ActivityAction for SecurityActivity {
    fn code(&self) -> &'static str {
        match self {
            Self::Login => "account.login",
            Self::Role(RoleChange::Granted) => "role.granted",
            Self::Role(RoleChange::Revoked) => "role.revoked",
            Self::ApiTokenCreated => "api_token.created",
            Self::ApiTokenRevoked => "api_token.revoked",
            Self::ClientGrant(GrantChange::Created) => "client_grant.created",
            Self::ClientGrant(GrantChange::Changed) => "client_grant.changed",
            Self::ClientGrant(GrantChange::Revoked) => "client_grant.revoked",
            Self::ClientGrant(GrantChange::Reconnected) => "client_grant.reconnected",
            Self::DataExported => "data.exported",
            Self::Consent(ConsentChange::Granted) => "consent.granted",
            Self::Consent(ConsentChange::Withdrawn) => "consent.withdrawn",
            Self::DataOpened => "data.opened",
        }
    }

    fn target_kind(&self) -> Option<&'static str> {
        match self {
            Self::ApiTokenCreated | Self::ApiTokenRevoked => Some("api_token"),
            Self::ClientGrant(_) => Some("client_grant"),
            _ => None,
        }
    }

    fn merges_repeats(&self) -> bool {
        false
    }
}

/// The account whose feed shows a security event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AffectedAccount<'a> {
    /// The id of the account in its feed, [`FeedOwner::Account`].
    pub id: Uuid,
    /// The name of the same account in an [`AuditAction`], its authentication subject.
    pub subject: &'a str,
    /// The credential of the caller. Take it from the authenticated principal, never from a request body.
    pub via: Via,
}

impl AffectedAccount<'_> {
    /// The feed entry for `action`, or `None` when this account may not see it.
    ///
    /// An action that names another account gives `None`. A read of a [`crate::Confidential`] value names no
    /// owner, so a read by anyone else counts as support that opened data of this account. An action of
    /// someone else has [`Via::System`], because the feed names no credential of another person.
    #[must_use]
    pub fn entry_for(&self, action: &AuditAction<'_>) -> Option<NewActivity<SecurityActivity>> {
        let own = |account: &str, event, target| {
            (account == self.subject)
                .then(|| self.entry(event, ActivityActor::Owner, self.via, target))
        };
        match *action {
            AuditAction::Login {
                account, outcome, ..
            } => own(account, SecurityActivity::Login, None)
                .map(|entry| NewActivity { outcome, ..entry }),
            AuditAction::RoleChanged {
                actor,
                account,
                change,
                ..
            } if account == self.subject => {
                let (actor, via) = self.seen_actor(actor);
                Some(self.entry(SecurityActivity::Role(change), actor, via, None))
            }
            AuditAction::ApiTokenCreated {
                account, token_id, ..
            } => own(account, SecurityActivity::ApiTokenCreated, Some(token_id)),
            AuditAction::ApiTokenRevoked { account, token_id } => {
                own(account, SecurityActivity::ApiTokenRevoked, Some(token_id))
            }
            AuditAction::OwnDataExported { account, .. } => {
                own(account, SecurityActivity::DataExported, None)
            }
            AuditAction::DataExported { account, .. } if account == self.subject => {
                let (actor, via) = self.seen_actor(None);
                Some(self.entry(SecurityActivity::DataExported, actor, via, None))
            }
            AuditAction::ConsentChanged(ChangedConsent {
                account, change, ..
            }) => own(account, SecurityActivity::Consent(change), None),
            AuditAction::ClientGrantChanged(grant) => self.grant_entry(grant),
            AuditAction::ConfidentialRead(ConfidentialRead {
                actor: Some(reader),
                ..
            }) if reader != self.subject => Some(self.entry(
                SecurityActivity::DataOpened,
                ActivityActor::Support,
                Via::System,
                None,
            )),
            AuditAction::RoleChanged { .. }
            | AuditAction::DataExported { .. }
            | AuditAction::SubjectErased { .. }
            | AuditAction::ConfigChanged { .. }
            | AuditAction::BillingChanged(_)
            | AuditAction::ConfidentialRead(_) => None,
        }
    }

    /// The first request of a client creates its grant, so the client itself is the credential there.
    fn grant_entry(&self, grant: ChangedClientGrant<'_>) -> Option<NewActivity<SecurityActivity>> {
        let via = match grant.change {
            GrantChange::Created => Via::OauthClient(grant.grant_id),
            GrantChange::Changed | GrantChange::Revoked | GrantChange::Reconnected => self.via,
        };
        let event = SecurityActivity::ClientGrant(grant.change);
        (grant.account == self.subject)
            .then(|| self.entry(event, ActivityActor::Owner, via, Some(grant.grant_id)))
    }

    fn seen_actor(&self, actor: Option<&str>) -> (ActivityActor, Via) {
        match actor {
            Some(actor) if actor == self.subject => (ActivityActor::Owner, self.via),
            Some(_) => (ActivityActor::Support, Via::System),
            None => (ActivityActor::System, Via::System),
        }
    }

    const fn entry(
        &self,
        action: SecurityActivity,
        actor: ActivityActor,
        via: Via,
        target: Option<Uuid>,
    ) -> NewActivity<SecurityActivity> {
        NewActivity {
            owner: FeedOwner::Account(self.id),
            actor,
            via,
            action,
            target,
            count: NonZeroU32::MIN,
            outcome: Outcome::Succeeded,
            decision: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::{AuditError, Code};

    const TOKEN: Uuid = Uuid::from_u128(7);
    const GRANT: Uuid = Uuid::from_u128(8);
    const ALICE: AffectedAccount<'static> = AffectedAccount {
        id: Uuid::from_u128(1),
        subject: "alice",
        via: Via::ApiToken(TOKEN),
    };

    fn seen(action: AuditAction<'_>) -> Option<(&'static str, ActivityActor, Via, Option<Uuid>)> {
        let entry = ALICE.entry_for(&action)?;
        assert_eq!(entry.owner, FeedOwner::Account(ALICE.id));
        Some((entry.action.code(), entry.actor, entry.via, entry.target))
    }

    #[test]
    fn every_code_is_valid_and_different() {
        let codes: BTreeSet<_> = SecurityActivity::ALL
            .iter()
            .map(ActivityAction::code)
            .collect();
        assert_eq!(codes.len(), SecurityActivity::ALL.len());
        for code in codes {
            assert!(Code::new(code).is_ok(), "{code}");
        }
    }

    #[test]
    fn an_action_on_another_account_stays_out_of_the_feed() {
        let permissions = BTreeSet::new();
        for (account, copied) in [("alice", true), ("bob", false)] {
            let created = seen(AuditAction::ApiTokenCreated {
                account,
                token_id: TOKEN,
                permissions: &permissions,
                ask_first: &permissions,
            });
            let expected = (
                "api_token.created",
                ActivityActor::Owner,
                ALICE.via,
                Some(TOKEN),
            );
            assert_eq!(created, copied.then_some(expected));
        }
    }

    #[test]
    fn support_shows_without_the_person_or_the_credential() -> Result<(), AuditError> {
        let (role, table) = (Code::new("admin")?, Code::new("drawing")?);
        let read = |actor| {
            seen(AuditAction::ConfidentialRead(ConfidentialRead {
                actor,
                table: &table,
                record_id: GRANT,
                purpose: &table,
            }))
        };
        let support = |code| Some((code, ActivityActor::Support, Via::System, None));
        assert_eq!(read(Some("operator")), support("data.opened"));
        assert_eq!(read(Some("alice")), None);
        assert_eq!(read(None), None);
        let granted = seen(AuditAction::RoleChanged {
            actor: Some("operator"),
            account: "alice",
            role: &role,
            change: RoleChange::Granted,
        });
        assert_eq!(granted, support("role.granted"));
        Ok(())
    }

    #[test]
    fn a_new_client_is_the_credential_of_its_own_grant() {
        let permissions = BTreeSet::new();
        for (change, code, via) in [
            (
                GrantChange::Created,
                "client_grant.created",
                Via::OauthClient(GRANT),
            ),
            (GrantChange::Revoked, "client_grant.revoked", ALICE.via),
        ] {
            let grant = ChangedClientGrant {
                account: "alice",
                grant_id: GRANT,
                change,
                permissions: &permissions,
                ask_first: &permissions,
            };
            let expected = (code, ActivityActor::Owner, via, Some(GRANT));
            assert_eq!(seen(AuditAction::ClientGrantChanged(grant)), Some(expected));
        }
    }
}
