{% if context.platform %}mod platform;
pub use platform::*;

{% endif %}{% if context.auth_enabled %}pub mod activity;
pub mod pending_actions;
pub mod permissions;

{% endif %}use std::future::Future;

{% if context.auth_enabled %}{% if context.worker %}use baukit_audit::Via;
{% endif %}use baukit_auth::{
    access::{Caller, {% if context.worker %}NeededPermissions, {% endif %}Selection},
    ask_first::MustAskFirst,
    chosen_objects::SelectionUnsupported,
    client_grant::GrantRequired,
    credential_usage::GrantLimitReached,
};
{% endif %}{% if context.worker %}use serde::{Deserialize, Serialize};
{% endif %}{% if context.auth_enabled or context.worker %}
{% endif %}{% if context.auth_enabled %}use {{ context.app_crate }}_domain::InternalUser;
{% endif %}use {{ context.app_crate }}_domain::Item;
use {{ context.app_crate }}_domain::ItemPull;
use {{ context.app_crate }}_domain::ItemPullPage;

use thiserror::Error;
use uuid::Uuid;

/// Time and randomness. Services read them only through these ports, so tests can pass
/// `baukit_test::SimClock` and seeded generators; the bin crate passes the system ones.
pub use baukit_core::clock::Clock;
pub use baukit_core::rng::{Rng, SecretRng, SecretRngError};

/// Item storage. Every read and write is scoped to the owner, so one owner never sees another's items.
{% if context.auth_enabled %}///
/// A write checks in its own transaction that the caller still may do it, so a token or an OAuth
/// client that the user revoked meanwhile changes nothing.
///
/// A read takes the items that the caller may reach, and a write reads them from the caller. An item
/// outside them is the same as one that does not exist.
{% endif %}pub trait ItemRepository: Send + Sync + 'static {
    fn list<'a>(
        &'a self,
        owner_id: &'a str,
{% if context.auth_enabled %}        selection: Selection<'a>,
{% endif %}    ) -> impl Future<Output = Result<Vec<Item>, RepositoryError>> + Send + 'a;
    fn get<'a>(
        &'a self,
        owner_id: &'a str,
        id: Uuid,
{% if context.auth_enabled %}        selection: Selection<'a>,
{% endif %}    ) -> impl Future<Output = Result<Option<Item>, RepositoryError>> + Send + 'a;
{% if context.auth_enabled %}    /// The revision of the item, for an action that waits until the user approves it.
    fn revision<'a>(
        &'a self,
        owner_id: &'a str,
        id: Uuid,
        selection: Selection<'a>,
    ) -> impl Future<Output = Result<Option<i64>, RepositoryError>> + Send + 'a;
    fn create<'a>(
        &'a self,
        caller: &'a Caller,
        item: Item,
    ) -> impl Future<Output = Result<Item, RepositoryError>> + Send + 'a;
    fn update<'a>(
        &'a self,
        caller: &'a Caller,
        item: Item,
    ) -> impl Future<Output = Result<Option<Item>, RepositoryError>> + Send + 'a;
{% else %}    fn create(&self, item: Item)
    -> impl Future<Output = Result<Item, RepositoryError>> + Send + '_;
    fn update(
        &self,
        item: Item,
    ) -> impl Future<Output = Result<Option<Item>, RepositoryError>> + Send + '_;
{% endif %}    fn delete<'a>(
        &'a self,
{% if context.auth_enabled %}        caller: &'a Caller,
{% endif %}        owner_id: &'a str,
        id: Uuid,
    ) -> impl Future<Output = Result<bool, RepositoryError>> + Send + 'a;
    /// The owner's item changes after the pull's cursor, deleted items included.
    fn pull<'a>(
        &'a self,
        owner_id: &'a str,
        pull: ItemPull,
    ) -> impl Future<Output = Result<ItemPullPage, RepositoryError>> + Send + 'a;
    fn ready(&self) -> impl Future<Output = Result<(), RepositoryError>> + Send + '_;
}

{% if context.worker %}pub const ITEM_CREATED_JOB_TYPE: &str = "item.created";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ItemCreatedJob {
    pub item_id: Uuid,
{% if context.auth_enabled %}    /// The credential that asked for the job, checked again when the job runs.
    pub requested_by: Requester,
{% endif %}}

{% if context.auth_enabled %}#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Requester {
    /// The account that owns the credential. A session has none, because nothing is stored for it.
    pub user_id: Option<Uuid>,
    pub via: Via,
    /// What the route or the tool that started the job needed. It is not what the credential may do
    /// now. A session has none, and neither has a job that an older release queued.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needed: Option<NeededPermissions>,
}

{% endif %}{% endif %}{% if context.auth_enabled %}pub trait UserRepository: Send + Sync + 'static {
    fn resolve_subject(
        &self,
        subject: String,
        authenticated_at: Option<jiff::Timestamp>,
    ) -> impl Future<Output = Result<InternalUser, RepositoryError>> + Send + '_;
}

{% endif %}#[derive(Debug, Error)]
pub enum RepositoryError {
{% if context.auth_enabled %}    #[error("profile erased")]
    ProfileErased,
    /// The write runs neither in the scope of an account nor in `with_system_writes`. This is a
    /// mistake in the wiring, so a retry cannot help.
    #[error("write outside the write fence")]
    NoWriteFence,
    /// The user has to change the grant of this OAuth client first.
    #[error(transparent)]
    GrantRequired(GrantRequired),
    #[error("the API token is revoked, expired or deleted")]
    InactiveToken,
    #[error("the caller lacks the permission")]
    PermissionDenied,
    /// The API token or OAuth client used up its writes of this day.
    #[error(transparent)]
    GrantLimitReached(GrantLimitReached),
    /// The user approves each use of this permission, and nobody approved this one.
    #[error(transparent)]
    MustAskFirst(MustAskFirst),
    /// The user limited the caller to chosen objects, and this write cannot be limited to them.
    #[error(transparent)]
    SelectionUnsupported(SelectionUnsupported),
    /// The write touches an object that the user did not choose for the caller.
    #[error("the object is not chosen for the caller")]
    OutsideSelection,
{% endif %}    #[error("item already exists")]
    Conflict,
    /// The cursor is below the owner's purge horizon or above its counter; pull again from zero.
    #[error("sync cursor needs a resync")]
    ResyncRequired { horizon_revision: i64 },
    #[error("sync cursor is negative")]
    InvalidCursor,
    #[error("repository unavailable")]
    Unavailable(#[source] Box<dyn std::error::Error + Send + Sync>),
}

impl RepositoryError {
    pub fn unavailable(error: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self::Unavailable(Box::new(error))
    }
}
