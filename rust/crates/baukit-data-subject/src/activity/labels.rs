use std::collections::{BTreeMap, BTreeSet};

use baukit_audit::{ActivityEntry, ActivityError, RecordedActor, Via};
use uuid::Uuid;

/// The port that names the ids of a feed when a user reads it.
///
/// `PostgresCredentialLabels` names API tokens and client grants. A product names its own targets
/// with a second implementation and passes both as a pair. In a pair the first name for an id wins.
pub trait ActivityLabels: Send + Sync {
    /// Names what it knows of `wanted` for the account `owner`.
    ///
    /// Look up only rows of `owner`, for example `WHERE owner_id = $1 AND id = ANY($2)`. Leave out
    /// an id without a row, and the entry then shows no name.
    ///
    /// # Errors
    ///
    /// [`ActivityError::Store`] when the names could not be read. The request then fails with 503.
    fn labels(
        &self,
        owner: Uuid,
        wanted: &WantedLabels,
    ) -> impl Future<Output = Result<LabelSet, ActivityError>> + Send;
}

impl<A: ActivityLabels, B: ActivityLabels> ActivityLabels for (A, B) {
    async fn labels(&self, owner: Uuid, wanted: &WantedLabels) -> Result<LabelSet, ActivityError> {
        let first = self.0.labels(owner, wanted).await?;
        let second = self.1.labels(owner, wanted).await?;
        Ok(first.or(second))
    }
}

/// The ids on one page of a feed that may have a name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WantedLabels {
    api_tokens: BTreeSet<Uuid>,
    oauth_clients: BTreeSet<Uuid>,
    members: BTreeSet<Uuid>,
    targets: BTreeMap<String, BTreeSet<Uuid>>,
}

impl WantedLabels {
    pub(super) fn of(entries: &[ActivityEntry]) -> Self {
        let mut wanted = Self::default();
        for entry in entries {
            wanted.add(entry);
        }
        wanted
    }

    fn add(&mut self, entry: &ActivityEntry) {
        match (entry.actor, entry.via) {
            (RecordedActor::Owner, Via::ApiToken(id)) => {
                self.api_tokens.insert(id);
            }
            (RecordedActor::Owner, Via::OauthClient(id)) => {
                self.oauth_clients.insert(id);
            }
            (RecordedActor::Member(id), _) => {
                self.members.insert(id);
            }
            _ => {}
        }
        if let (Some(kind), Some(id)) = (&entry.target_kind, entry.target_id) {
            self.targets
                .entry(kind.as_str().to_owned())
                .or_default()
                .insert(id);
        }
    }

    /// The API tokens that the owner acted with.
    #[must_use]
    pub const fn api_tokens(&self) -> &BTreeSet<Uuid> {
        &self.api_tokens
    }

    /// The client grants that the owner's agents acted with.
    #[must_use]
    pub const fn oauth_clients(&self) -> &BTreeSet<Uuid> {
        &self.oauth_clients
    }

    /// The accounts of organization members that acted.
    #[must_use]
    pub const fn members(&self) -> &BTreeSet<Uuid> {
        &self.members
    }

    /// The targets of one kind, such as `note`.
    pub fn targets(&self, kind: &str) -> impl Iterator<Item = Uuid> {
        self.targets.get(kind).into_iter().flatten().copied()
    }
}

/// The name of a credential and whether it still works.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CredentialLabel {
    pub(super) name: String,
    pub(super) active: bool,
}

/// The names that an [`ActivityLabels`] found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LabelSet {
    api_tokens: BTreeMap<Uuid, CredentialLabel>,
    oauth_clients: BTreeMap<Uuid, CredentialLabel>,
    members: BTreeMap<Uuid, String>,
    targets: BTreeMap<String, BTreeMap<Uuid, String>>,
}

impl LabelSet {
    /// Names an API token. `active` is false after its revocation or expiry.
    pub fn name_api_token(&mut self, id: Uuid, name: impl Into<String>, active: bool) {
        let name = name.into();
        self.api_tokens.insert(id, CredentialLabel { name, active });
    }

    /// Names the grant of an OAuth client. `active` is false after its revocation or expiry.
    pub fn name_oauth_client(&mut self, id: Uuid, name: impl Into<String>, active: bool) {
        let name = name.into();
        self.oauth_clients
            .insert(id, CredentialLabel { name, active });
    }

    /// Names a member of an organization. Never name a person of the support staff.
    pub fn name_member(&mut self, id: Uuid, name: impl Into<String>) {
        self.members.insert(id, name.into());
    }

    /// Names a target of one kind, such as `note`.
    pub fn name_target(&mut self, kind: &str, id: Uuid, name: impl Into<String>) {
        self.targets
            .entry(kind.to_owned())
            .or_default()
            .insert(id, name.into());
    }

    pub(super) fn api_token(&self, id: Uuid) -> Option<&CredentialLabel> {
        self.api_tokens.get(&id)
    }

    pub(super) fn oauth_client(&self, id: Uuid) -> Option<&CredentialLabel> {
        self.oauth_clients.get(&id)
    }

    pub(super) fn member(&self, id: Uuid) -> Option<&str> {
        self.members.get(&id).map(String::as_str)
    }

    pub(super) fn target(&self, kind: &str, id: Uuid) -> Option<&str> {
        self.targets.get(kind)?.get(&id).map(String::as_str)
    }

    fn or(mut self, mut other: Self) -> Self {
        other.api_tokens.append(&mut self.api_tokens);
        other.oauth_clients.append(&mut self.oauth_clients);
        other.members.append(&mut self.members);
        for (kind, mut names) in self.targets {
            other.targets.entry(kind).or_default().append(&mut names);
        }
        other
    }
}
