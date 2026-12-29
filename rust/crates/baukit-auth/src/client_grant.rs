//! What each connected OAuth client, for example an AI assistant, may do for an account.
//!
//! The first request of a client stores a [`ClientGrant`] with the default permissions of the product
//! that the token also carries. The user changes, revokes and renews it in the product.
//! [`ClientGrantService::caller`] reads the row on every request, so a revoke acts on the next one.
//! [`check_client_grant`] does that for the routes of a product. A request that a revoke overtakes
//! still runs, so a write reads the row again in its transaction, with `Caller::recheck`.
//!
//! ```
//! use std::sync::Arc;
//!
//! use baukit_auth::{
//!     Principal,
//!     access::{Caller, Permission},
//!     client_grant::{ClientGrantError, ClientGrantService, ClientGrantStore},
//! };
//! use uuid::Uuid;
//!
//! const DEFAULTS: &[Permission] = &[Permission::new("notes:read")];
//!
//! # async fn example(
//! #     store: Arc<impl ClientGrantStore>,
//! #     owner_id: Uuid,
//! #     principal: &Principal,
//! # ) -> Result<(), Box<dyn std::error::Error>> {
//! let grants = ClientGrantService::new(store, DEFAULTS)?;
//! let caller: Result<Caller, ClientGrantError> = grants.caller(owner_id, principal).await;
//! # Ok(())
//! # }
//! ```

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt,
    future::Future,
    num::NonZeroU32,
    sync::Arc,
};

use baukit_core::{
    clock::{Clock, SystemClock},
    limits::check_no_nul,
};
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Deserializer};
use uuid::Uuid;

use self::adapter_error::AdapterError;
use crate::{
    Principal,
    access::{Action, Caller, ChosenObjects, Permission, action_of},
    ask_first::{ASK_FIRST_DEFAULTS, AskFirstChange, Askable},
    chosen_objects::{InvalidResources, Narrowable, ResourcesChange},
};

pub(crate) mod adapter_error;
mod check;
#[cfg(feature = "sqlx-postgres")]
mod postgres;
#[cfg(feature = "sqlx-postgres")]
pub(crate) mod recheck;

pub use check::{
    GRANT_REQUIRED_CODE, GrantCheck, GrantDenial, GrantOwner, GrantOwnerError, GrantReadError,
    GrantRequired, ManageUrl, ManageUrlError, check_client_grant,
};
#[cfg(feature = "sqlx-postgres")]
pub use postgres::{PostgresClientGrantStore, erase_owner_client_grants};
#[cfg(feature = "sqlx-postgres")]
pub use recheck::{
    OwnTokenRow, RecheckError, recheck_credential, recheck_credential_objects, recheck_own_token,
    recheck_started_job, reserve_spend,
};

/// Reference PostgreSQL schema of [`PostgresClientGrantStore`].
///
/// Copy it into a product migration and add the owner foreign key with `ON DELETE CASCADE`, as the
/// header of the file describes. Without the key, a client whose first request ends after the erasure
/// of the account leaves a row.
#[cfg(feature = "sqlx-postgres")]
pub const POSTGRES_CLIENT_GRANTS_MIGRATION_SQL: &str =
    include_str!("../migrations/0007_baukit_auth_client_grants.sql");

/// How long a new grant lasts: 90 days.
pub const CLIENT_GRANT_LIFETIME: SignedDuration = SignedDuration::from_hours(90 * 24);
/// Longest time from a change of a grant to its expiry: 365 days.
pub const MAX_CLIENT_GRANT_LIFETIME: SignedDuration = SignedDuration::from_hours(365 * 24);
/// Most permissions one grant may hold.
pub const MAX_CLIENT_GRANT_PERMISSIONS: usize = 64;
/// Longest label of a grant, in characters after trimming.
pub const MAX_CLIENT_GRANT_LABEL_LENGTH: usize = 100;
/// Most grants that [`ClientGrantStore::list_for_owner`] returns.
pub const MAX_LISTED_CLIENT_GRANTS: usize = 200;
/// Longest OAuth client id, in bytes. A client id can be the URL of a metadata document.
pub const MAX_CLIENT_ID_LENGTH: usize = 2048;
const MAX_ISSUER_LENGTH: usize = 512;

/// The stored connection between an account and an OAuth client.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClientGrant {
    /// Identifies this connection. A reconnect gives a new id.
    pub id: Uuid,
    /// Account the client acts for.
    pub owner_id: Uuid,
    /// Issuer of the client's tokens.
    pub issuer: String,
    /// OAuth client id, unique within the issuer.
    pub client_id: String,
    /// Name the user gave the connection.
    pub label: Option<String>,
    /// Permissions the user allows. The scopes of the token still limit them.
    pub permissions: BTreeSet<String>,
    /// Those of `permissions` for which the client has to ask the user before each use.
    pub ask_first: BTreeSet<String>,
    /// Most writes on one day in UTC, or `None` for no limit.
    pub write_limit_per_day: Option<NonZeroU32>,
    /// Most units to spend on one day in UTC, or `None` for no limit.
    pub spend_limit_per_day: Option<NonZeroU32>,
    /// The objects that the user chose for the client.
    pub resources: ChosenObjects,
    /// When the client connected or reconnected.
    pub created_at: Timestamp,
    /// When the grant stops working.
    pub expires_at: Timestamp,
    /// When the client last used the grant.
    pub last_used_at: Option<Timestamp>,
    /// When the user revoked the grant, if they did.
    pub revoked_at: Option<Timestamp>,
}

impl ClientGrant {
    /// Returns whether the grant is neither revoked nor expired at `now`.
    #[must_use]
    pub fn is_active_at(&self, now: Timestamp) -> bool {
        self.revoked_at.is_none() && self.expires_at > now
    }
}

/// The row of a client that makes its first request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NewClientGrant {
    /// Identifies the connection.
    pub id: Uuid,
    /// Account the client acts for.
    pub owner_id: Uuid,
    /// Issuer of the client's tokens.
    pub issuer: String,
    /// OAuth client id.
    pub client_id: String,
    /// Permissions of the grant.
    pub permissions: BTreeSet<String>,
    /// When the client connected.
    pub created_at: Timestamp,
    /// When the grant stops working.
    pub expires_at: Timestamp,
}

/// The grant that replaces a revoked or expired one of the same client.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReplacementGrant {
    /// Identifies the new connection.
    pub id: Uuid,
    /// Permissions of the new grant.
    pub permissions: BTreeSet<String>,
    /// When the user reconnected the client.
    pub created_at: Timestamp,
    /// When the new grant stops working.
    pub expires_at: Timestamp,
}

/// What a change does with a daily limit.
///
/// In a request it is the field's value: missing keeps the limit, with `#[serde(default)]` on the
/// field, `null` removes it and a number sets it. A client that does not know the field then takes no
/// limit away.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LimitChange<L = NonZeroU32> {
    /// Leaves the limit as it is stored.
    #[default]
    Keep,
    /// No limit.
    Remove,
    /// The new limit.
    Set(L),
}

impl<L> LimitChange<L> {
    /// The limit after the change of a credential whose limit is `stored`.
    #[must_use]
    pub fn applied_to(self, stored: Option<L>) -> Option<L> {
        match self {
            Self::Keep => stored,
            Self::Remove => None,
            Self::Set(limit) => Some(limit),
        }
    }
}

impl<'de, L: Deserialize<'de>> Deserialize<'de> for LimitChange<L> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Option::deserialize(deserializer)?.map_or(Self::Remove, Self::Set))
    }
}

/// What a user sets on an active grant. It replaces the label, the permissions and the expiry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClientGrantChange {
    /// Name of the connection, 1 to 100 characters after trimming, or `None` for no name.
    pub label: Option<String>,
    /// At most 64 permissions, each `<resource>:<action>`. An empty set allows nothing.
    pub permissions: BTreeSet<String>,
    /// For which of them the client has to ask the user before each use. The service accepts those that
    /// [`ClientGrantService::with_ask_first`] names.
    pub ask_first: AskFirstChange,
    /// Most writes on one day in UTC. [`LimitChange::Keep`] leaves the stored limit.
    pub write_limit_per_day: LimitChange,
    /// Most units to spend on one day in UTC. [`LimitChange::Keep`] leaves the stored limit.
    pub spend_limit_per_day: LimitChange,
    /// The objects that the client may reach. [`ClientGrantService::with_chosen_objects`] names the
    /// permissions that they can limit.
    pub resources: ResourcesChange,
    /// Expiry, in the future and at most [`MAX_CLIENT_GRANT_LIFETIME`] away.
    pub expires_at: Timestamp,
}

/// A [`ClientGrantStore`] could not complete an operation.
///
/// It keeps the error of the adapter as its source. The display text never includes it.
#[derive(Clone, Debug)]
pub struct ClientGrantStoreError(AdapterError);

impl ClientGrantStoreError {
    /// Keeps the error of an adapter as the source.
    pub fn new(error: impl Into<Box<dyn Error + Send + Sync>>) -> Self {
        Self(AdapterError::new(error))
    }
}

impl fmt::Display for ClientGrantStoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("client grant store failed")
    }
}

impl Error for ClientGrantStoreError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.0.as_source())
    }
}

/// Failure of [`ClientGrantStore::change`].
#[derive(Clone, Debug, thiserror::Error)]
pub enum ClientGrantChangeError {
    /// The client cannot have the chosen objects after the change.
    #[error(transparent)]
    InvalidResources(#[from] InvalidResources),
    /// The store failed.
    #[error(transparent)]
    Storage(#[from] ClientGrantStoreError),
}

/// Storage port for the grants of OAuth clients.
///
/// Each client of an account has at most one current grant. It stays current after a revoke or its
/// expiry until [`Self::reconnect`] replaces it. Every method but [`Self::find_or_create`] names the
/// owner and answers for a grant of another account as for a missing one.
pub trait ClientGrantStore: Send + Sync + 'static {
    /// Returns the current grant of the client, also a revoked or expired one, and stores `first`
    /// when the client has none.
    ///
    /// Of several calls for a new client one stores its row, and all return that row.
    fn find_or_create(
        &self,
        first: NewClientGrant,
    ) -> impl Future<Output = Result<ClientGrant, ClientGrantStoreError>> + Send;

    /// Records that the grant was used at `used_at`, unless a later use is stored.
    ///
    /// An adapter may skip the update while a transaction holds the row.
    fn touch_last_used(
        &self,
        owner_id: Uuid,
        grant_id: Uuid,
        used_at: Timestamp,
    ) -> impl Future<Output = Result<(), ClientGrantStoreError>> + Send;

    /// Changes a current grant that is active at `now`. Returns `None` when there is none.
    ///
    /// It decides with [`ResourcesChange::applied_to`] on the objects of the locked row, and changes
    /// nothing when that refuses.
    fn change(
        &self,
        owner_id: Uuid,
        grant_id: Uuid,
        change: ClientGrantChange,
        now: Timestamp,
    ) -> impl Future<Output = Result<Option<ClientGrant>, ClientGrantChangeError>> + Send;

    /// Revokes a current grant. Returns `false` when there is none that is not yet revoked.
    fn revoke(
        &self,
        owner_id: Uuid,
        grant_id: Uuid,
        revoked_at: Timestamp,
    ) -> impl Future<Output = Result<bool, ClientGrantStoreError>> + Send;

    /// Replaces a current grant that is revoked or expired at `replacement.created_at`, and keeps
    /// its client, label and daily limits, but not its chosen objects. Returns `None` when there is
    /// none.
    fn reconnect(
        &self,
        owner_id: Uuid,
        grant_id: Uuid,
        replacement: ReplacementGrant,
    ) -> impl Future<Output = Result<Option<ClientGrant>, ClientGrantStoreError>> + Send;

    /// Lists at most [`MAX_LISTED_CLIENT_GRANTS`] current grants of one account: those that are active
    /// at `now` first, then newest first.
    fn list_for_owner(
        &self,
        owner_id: Uuid,
        now: Timestamp,
    ) -> impl Future<Output = Result<Vec<ClientGrant>, ClientGrantStoreError>> + Send;
}

/// The product named a default permission that a new client must not get.
#[derive(Clone, Copy, Debug, Eq, thiserror::Error, PartialEq)]
pub enum DefaultPermissionError {
    /// The permission is malformed or its action is not `read`.
    #[error("`{0}` cannot be a default permission of a new client, only `<resource>:read` can")]
    NotRead(Permission),
    /// The permission of one of the product's own clients is not `<resource>:<action>`.
    #[error("`{0}` is no permission of the form <resource>:<action>")]
    Malformed(Permission),
    /// There are more than 64 permissions.
    #[error("a new client cannot get more than 64 default permissions")]
    TooMany,
}

/// Failure to use, change or list a grant.
#[derive(Debug, thiserror::Error)]
pub enum ClientGrantError {
    /// The token names no issuer or client, or one of them is too long to store.
    #[error("the token does not name an OAuth client")]
    UnidentifiedClient,
    /// The user revoked the grant. Only [`ClientGrantService::reconnect`] lets the client in again.
    #[error("the user revoked this connection")]
    Revoked,
    /// The grant expired. Only [`ClientGrantService::reconnect`] lets the client in again.
    #[error("this connection has expired")]
    Expired,
    /// The account has no grant with that id in a state that allows the operation.
    #[error("client grant was not found")]
    NotFound,
    /// The label is empty, longer than 100 characters or holds a NUL character.
    #[error("client grant label must contain between 1 and 100 characters and no NUL character")]
    InvalidLabel,
    /// The expiry is not in the future or more than 365 days away.
    #[error("client grant expiry must be in the future and at most 365 days away")]
    InvalidExpiry,
    /// There are more than 64 permissions, or one is not `<resource>:<action>`. Or the client should ask
    /// first for a permission that it lacks or that [`ClientGrantService::with_ask_first`] does not name.
    #[error("client grant takes at most 64 permissions of the form <resource>:<action>")]
    InvalidPermissions,
    /// The client cannot have the chosen objects, or a chosen type would be left without a permission.
    #[error(transparent)]
    InvalidResources(#[from] InvalidResources),
    /// The store failed. Refuse the request, since nobody knows whether the grant still holds.
    #[error("client grant storage failed")]
    Storage(#[from] ClientGrantStoreError),
}

impl From<ClientGrantChangeError> for ClientGrantError {
    fn from(error: ClientGrantChangeError) -> Self {
        match error {
            ClientGrantChangeError::InvalidResources(refused) => Self::InvalidResources(refused),
            ClientGrantChangeError::Storage(error) => Self::Storage(error),
        }
    }
}

/// Reads and manages the grants of OAuth clients.
pub struct ClientGrantService<S, C = SystemClock> {
    store: Arc<S>,
    defaults: BTreeSet<String>,
    own_clients: BTreeMap<String, BTreeSet<String>>,
    askable: Askable,
    narrowable: Narrowable,
    clock: C,
}

impl<S, C: Clone> Clone for ClientGrantService<S, C> {
    fn clone(&self) -> Self {
        Self {
            store: Arc::clone(&self.store),
            defaults: self.defaults.clone(),
            own_clients: self.own_clients.clone(),
            askable: self.askable.clone(),
            narrowable: self.narrowable.clone(),
            clock: self.clock.clone(),
        }
    }
}

impl<S, C> fmt::Debug for ClientGrantService<S, C> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ClientGrantService")
            .field("defaults", &self.defaults)
            .field("own_clients", &self.own_clients)
            .field("askable", &self.askable)
            .field("narrowable", &self.narrowable)
            .finish_non_exhaustive()
    }
}

impl<S: ClientGrantStore> ClientGrantService<S> {
    /// Creates a service that gives a new client the permissions in `defaults`.
    ///
    /// Name only permissions whose data is harmless. Health, finance and journal data start off, and
    /// the user turns them on.
    ///
    /// # Errors
    ///
    /// Returns [`DefaultPermissionError`] for a permission whose action is not `read` and for more
    /// than 64 permissions.
    pub fn new(store: Arc<S>, defaults: &[Permission]) -> Result<Self, DefaultPermissionError> {
        if let Some(refused) = defaults
            .iter()
            .find(|permission| permission.action() != Some(Action::Read))
        {
            return Err(DefaultPermissionError::NotRead(*refused));
        }
        Ok(Self {
            store,
            defaults: start_permissions(defaults)?,
            own_clients: BTreeMap::new(),
            askable: Askable::default(),
            narrowable: Narrowable::default(),
            clock: SystemClock,
        })
    }
}

impl<S, C> ClientGrantService<S, C> {
    /// Names OAuth clients of the product itself that act for a user without being the user's
    /// session, such as a browser extension, a command-line tool or a hub that signs in to the
    /// products it connects.
    ///
    /// A new grant of such a client starts with `permissions` that its token also carries, not with
    /// the defaults, so it can write after the sign-in without a visit to the settings page. The user
    /// still sees the grant and can limit or revoke it, and it ends after
    /// [`CLIENT_GRANT_LIFETIME`]. Name only clients that the product ships.
    ///
    /// Call it once per list of permissions. Each call adds its clients, and for a client named
    /// twice the later list counts. Anyone can use the id of a public client, such as that of a
    /// browser extension, so give it a list of its own without what no such client needs.
    ///
    /// Web and mobile apps are the user's session and need no grant:
    /// [`OidcConfig::with_first_party_clients`](crate::OidcConfig::with_first_party_clients).
    ///
    /// # Errors
    ///
    /// Returns [`DefaultPermissionError`] for a permission that is not `<resource>:<action>` and for
    /// more than 64 permissions.
    pub fn with_own_clients<I, T>(
        mut self,
        clients: I,
        permissions: &[Permission],
    ) -> Result<Self, DefaultPermissionError>
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        if let Some(refused) = permissions
            .iter()
            .find(|permission| permission.action().is_none())
        {
            return Err(DefaultPermissionError::Malformed(*refused));
        }
        let permissions = start_permissions(permissions)?;
        self.own_clients.extend(
            clients
                .into_iter()
                .map(|client| (client.into(), permissions.clone())),
        );
        Ok(self)
    }

    /// Names the permissions for which the user can make a client ask before each use.
    ///
    /// When the user adds one of them to a grant and does not choose, the client asks first, as
    /// [`ASK_FIRST_DEFAULTS`] says. It ignores a permission without the mark of
    /// [`Permission::askable`]. Without this call no client asks. A client of
    /// [`with_own_clients`](Self::with_own_clients) starts without questions.
    #[must_use]
    pub fn with_ask_first(mut self, permissions: &[Permission]) -> Self {
        self.askable = Askable::new(permissions);
        self
    }

    /// Names the permissions that the user can limit to [chosen objects](crate::chosen_objects).
    ///
    /// It ignores a permission without [`Permission::within`]. Without this call no client can be limited.
    #[must_use]
    pub fn with_chosen_objects(mut self, permissions: &[Permission]) -> Self {
        self.narrowable = Narrowable::new(permissions);
        self
    }

    /// Reads the current time from `clock`.
    #[must_use]
    pub fn with_clock<D: Clock>(self, clock: D) -> ClientGrantService<S, D> {
        ClientGrantService {
            store: self.store,
            defaults: self.defaults,
            own_clients: self.own_clients,
            askable: self.askable,
            narrowable: self.narrowable,
            clock,
        }
    }
}

impl<S: ClientGrantStore, C: Clock> ClientGrantService<S, C> {
    /// Returns the caller behind a verified principal of the account `owner_id`.
    ///
    /// A session and an API token give the same caller as [`Caller::from_principal`] and read no
    /// grant. Any other principal is an OAuth client. Its grant is read from the store on every call
    /// and created on the first one with the default permissions that the token also carries, or with
    /// those of [`with_own_clients`](Self::with_own_clients).
    ///
    /// # Errors
    ///
    /// Returns [`ClientGrantError::UnidentifiedClient`], [`ClientGrantError::Revoked`] or
    /// [`ClientGrantError::Expired`] when the client may do nothing, and
    /// [`ClientGrantError::Storage`] when the store fails.
    pub async fn caller(
        &self,
        owner_id: Uuid,
        principal: &Principal,
    ) -> Result<Caller, ClientGrantError> {
        if principal.is_session() || principal.api_token().is_some() {
            return Ok(Caller::from_principal(principal));
        }
        let now = self.clock.now();
        let first = self.first_grant(owner_id, principal, now)?;
        let grant = self.store.find_or_create(first).await?;
        if grant.revoked_at.is_some() {
            return Err(ClientGrantError::Revoked);
        }
        if !grant.is_active_at(now) {
            return Err(ClientGrantError::Expired);
        }
        self.store.touch_last_used(owner_id, grant.id, now).await?;
        Ok(Caller::from_client_grant(principal, &grant))
    }

    fn first_grant(
        &self,
        owner_id: Uuid,
        principal: &Principal,
        now: Timestamp,
    ) -> Result<NewClientGrant, ClientGrantError> {
        let (issuer, client_id) = client_of(principal)?;
        Ok(NewClientGrant {
            id: Uuid::now_v7(),
            owner_id,
            permissions: self
                .start_of(&client_id)
                .intersection(principal.scopes())
                .cloned()
                .collect(),
            issuer,
            client_id,
            created_at: now,
            expires_at: now + CLIENT_GRANT_LIFETIME,
        })
    }

    fn start_of(&self, client_id: &str) -> &BTreeSet<String> {
        self.own_clients.get(client_id).unwrap_or(&self.defaults)
    }

    /// Lists at most [`MAX_LISTED_CLIENT_GRANTS`] clients connected to the account, active ones first,
    /// then newest first.
    ///
    /// Revoked and expired grants are in the list, so the user can reconnect them. A grant that a
    /// reconnect replaced is not.
    ///
    /// # Errors
    ///
    /// Returns [`ClientGrantError::Storage`] when the store fails.
    pub async fn list_for_owner(
        &self,
        owner_id: Uuid,
    ) -> Result<Vec<ClientGrant>, ClientGrantError> {
        Ok(self
            .store
            .list_for_owner(owner_id, self.clock.now())
            .await?)
    }

    /// Sets label, permissions, daily limits, chosen objects and expiry of an active grant of the account.
    ///
    /// Call it only for the user's own session. The product checks that it knows the permissions.
    ///
    /// # Errors
    ///
    /// Returns [`ClientGrantError::InvalidLabel`], [`ClientGrantError::InvalidPermissions`],
    /// [`ClientGrantError::InvalidResources`] or [`ClientGrantError::InvalidExpiry`] for a refused value, [`ClientGrantError::NotFound`] when
    /// the account has no active grant `grant_id`, and [`ClientGrantError::Storage`] when the store
    /// fails.
    pub async fn change(
        &self,
        owner_id: Uuid,
        grant_id: Uuid,
        change: ClientGrantChange,
    ) -> Result<ClientGrant, ClientGrantError> {
        let now = self.clock.now();
        let mut change = validated(change, &self.askable, now)?;
        let types = self.narrowable.types_of(&change.permissions);
        change.resources = change.resources.with_types(types);
        self.store
            .change(owner_id, grant_id, change, now)
            .await?
            .ok_or(ClientGrantError::NotFound)
    }

    /// Revokes a grant of the account. The next request of the client is refused.
    ///
    /// Call it only for the user's own session.
    ///
    /// # Errors
    ///
    /// Returns [`ClientGrantError::NotFound`] when the account has no unrevoked grant `grant_id`, and
    /// [`ClientGrantError::Storage`] when the store fails.
    pub async fn revoke(&self, owner_id: Uuid, grant_id: Uuid) -> Result<(), ClientGrantError> {
        let now = self.clock.now();
        if self.store.revoke(owner_id, grant_id, now).await? {
            Ok(())
        } else {
            Err(ClientGrantError::NotFound)
        }
    }

    /// Lets a client with a revoked or expired grant in again, with a new grant.
    ///
    /// The new grant has another id, the old label, the old daily limits and the default permissions, or
    /// those of [`with_own_clients`](Self::with_own_clients). It starts without counted writes and without
    /// chosen objects. Call it only for the user's own session.
    ///
    /// # Errors
    ///
    /// Returns [`ClientGrantError::NotFound`] when the account has no revoked or expired grant
    /// `grant_id` that is still current, and [`ClientGrantError::Storage`] when the store fails.
    pub async fn reconnect(
        &self,
        owner_id: Uuid,
        grant_id: Uuid,
    ) -> Result<ClientGrant, ClientGrantError> {
        let now = self.clock.now();
        let permissions = self.replacement_permissions(owner_id, grant_id).await?;
        let replacement = ReplacementGrant {
            id: Uuid::now_v7(),
            permissions,
            created_at: now,
            expires_at: now + CLIENT_GRANT_LIFETIME,
        };
        self.store
            .reconnect(owner_id, grant_id, replacement)
            .await?
            .ok_or(ClientGrantError::NotFound)
    }

    async fn replacement_permissions(
        &self,
        owner_id: Uuid,
        grant_id: Uuid,
    ) -> Result<BTreeSet<String>, ClientGrantError> {
        if self.own_clients.is_empty() {
            return Ok(self.defaults.clone());
        }
        let listed = self.list_for_owner(owner_id).await?;
        let grant = listed.iter().find(|grant| grant.id == grant_id);
        Ok(grant
            .map_or(&self.defaults, |grant| self.start_of(&grant.client_id))
            .clone())
    }
}

fn start_permissions(
    permissions: &[Permission],
) -> Result<BTreeSet<String>, DefaultPermissionError> {
    let permissions: BTreeSet<_> = permissions
        .iter()
        .map(|permission| permission.as_str().to_owned())
        .collect();
    if permissions.len() > MAX_CLIENT_GRANT_PERMISSIONS {
        return Err(DefaultPermissionError::TooMany);
    }
    Ok(permissions)
}

fn client_of(principal: &Principal) -> Result<(String, String), ClientGrantError> {
    Ok((
        identifier(principal.issuer(), MAX_ISSUER_LENGTH)?,
        identifier(principal.client_id(), MAX_CLIENT_ID_LENGTH)?,
    ))
}

fn identifier(value: Option<&str>, maximum: usize) -> Result<String, ClientGrantError> {
    value
        .filter(|value| (1..=maximum).contains(&value.len()) && check_no_nul(value).is_ok())
        .map(str::to_owned)
        .ok_or(ClientGrantError::UnidentifiedClient)
}

fn validated(
    change: ClientGrantChange,
    askable: &Askable,
    now: Timestamp,
) -> Result<ClientGrantChange, ClientGrantError> {
    let label = change.label.map(|label| label.trim().to_owned());
    if label.as_deref().is_some_and(|label| {
        !(1..=MAX_CLIENT_GRANT_LABEL_LENGTH).contains(&label.chars().count())
            || check_no_nul(label).is_err()
    }) {
        return Err(ClientGrantError::InvalidLabel);
    }
    if change.permissions.len() > MAX_CLIENT_GRANT_PERMISSIONS
        || !change
            .permissions
            .iter()
            .all(|permission| action_of(permission).is_some())
        || !change
            .ask_first
            .chosen()
            .is_none_or(|chosen| askable.allow(chosen, &change.permissions))
    {
        return Err(ClientGrantError::InvalidPermissions);
    }
    if change.expires_at <= now || change.expires_at.duration_since(now) > MAX_CLIENT_GRANT_LIFETIME
    {
        return Err(ClientGrantError::InvalidExpiry);
    }
    let added = askable.started(ASK_FIRST_DEFAULTS.client_grants, &change.permissions);
    Ok(ClientGrantChange {
        label,
        ask_first: change.ask_first.with_added(added),
        ..change
    })
}
