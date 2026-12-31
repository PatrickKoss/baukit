use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    future::Future,
    num::NonZeroU32,
    sync::Arc,
};

use jiff::{SignedDuration, Timestamp};
use thiserror::Error;
use uuid::Uuid;

use baukit_audit::{AuditEvents, NoAuditEvents};
use baukit_core::clock::{Clock, SystemClock};
use baukit_core::error_text::error_without_values;
use baukit_core::limits::check_no_nul;

use crate::access::{ChosenObjects, Permission, action_of};
use crate::ask_first::{ASK_FIRST_DEFAULTS, Askable};
use crate::chosen_objects::{CheckedObjects, InvalidResources, Narrowable};
use crate::constant_time_eq;

mod audit;
mod format;
mod issued;
mod verifier;

#[cfg(feature = "sqlx-postgres")]
pub(crate) use audit::permission_codes;
pub use audit::{ApiTokenAuditAccount, OwnerIdIsSubject};
use audit::{TokenAudit, TokenChange};
pub use format::{ApiTokenFormat, ApiTokenFormatError, hash_api_token};
pub use issued::{GeneratedApiToken, IssuedApiToken};
pub use verifier::ApiTokenVerifier;

/// Marker used when a product does not choose its own.
pub const DEFAULT_API_TOKEN_MARKER: &str = "bk_";

const SECRET_LENGTH: usize = 32;
const DISPLAY_PREFIX_LENGTH: usize = 8;
/// Longest API token name, in characters after trimming.
pub const MAX_API_TOKEN_NAME_LENGTH: usize = 100;
const MAX_NAME_LENGTH: usize = MAX_API_TOKEN_NAME_LENGTH;
/// Longest time from the creation of an API token to its expiry: 365 days.
pub const MAX_API_TOKEN_LIFETIME: SignedDuration = SignedDuration::from_hours(365 * 24);
/// Most permissions one API token may carry.
pub const MAX_API_TOKEN_GRANTS: usize = 64;
/// Most tokens that [`ApiTokenStore::list_for_owner`] returns.
pub const MAX_LISTED_API_TOKENS: usize = 200;
const MAX_POLICY_CODE_LENGTH: usize = 64;
const MAX_POLICY_DETAIL_COUNT: usize = 8;
const MAX_POLICY_DETAIL_NAME_LENGTH: usize = 64;
const BASE62_LEN: u8 = 62;
const BASE62: &[u8; BASE62_LEN as usize] =
    b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// One stored personal access token, without any secret material.
///
/// `display_prefix` is the leading characters of the presented token, kept so a
/// list view can tell two tokens apart. It is a strict prefix of the secret and
/// never enough to reconstruct it.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct ApiToken {
    /// Stable identifier of the token row.
    pub id: Uuid,
    /// Principal the token acts for.
    pub owner_id: Uuid,
    /// Human-chosen label shown in a token list.
    pub name: String,
    /// Leading characters of the presented token, safe to display.
    pub display_prefix: String,
    /// Permissions stored with the token.
    pub grants: BTreeSet<String>,
    /// Those of `grants` for which the token has to ask the user before each use.
    pub ask_first: BTreeSet<String>,
    /// Most writes on one day in UTC, or `None` for no limit.
    pub write_limit_per_day: Option<NonZeroU32>,
    /// Most units to spend on one day in UTC, or `None` for no limit.
    pub spend_limit_per_day: Option<NonZeroU32>,
    /// The objects that the user chose for the token.
    pub resources: ChosenObjects,
    /// When the token was issued.
    pub created_at: Timestamp,
    /// When the token stops being accepted. The service issues no token without it, but the column
    /// allows a row without an expiry.
    pub expires_at: Option<Timestamp>,
    /// When the token last authenticated a request.
    pub last_used_at: Option<Timestamp>,
    /// When the token was revoked, if it was.
    pub revoked_at: Option<Timestamp>,
}

impl ApiToken {
    /// Returns whether the token is still usable at `now`.
    #[must_use]
    pub fn is_active_at(&self, now: Timestamp) -> bool {
        self.revoked_at.is_none() && self.expires_at.is_none_or(|expires_at| expires_at > now)
    }
}

/// Creation request for a personal access token.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NewApiToken {
    /// Human-chosen label, 1 to 100 characters after trimming.
    pub name: String,
    /// Expiry, in the future and at most [`MAX_API_TOKEN_LIFETIME`] away.
    pub expires_at: Timestamp,
    /// Permissions, stored in the same write as the token.
    ///
    /// A token carries 1 to 64, each `<resource>:<action>` as
    /// [`Permission`](crate::access::Permission) describes.
    pub grants: BTreeSet<String>,
    /// Those of `grants` for which the token has to ask the user before each use, or `None` for what
    /// [`ASK_FIRST_DEFAULTS`] says. [`ApiTokenService::with_ask_first`] names those that it accepts.
    pub ask_first: Option<BTreeSet<String>>,
    /// Most writes on one day in UTC, or `None` for no limit.
    pub write_limit_per_day: Option<NonZeroU32>,
    /// Most units to spend on one day in UTC, or `None` for no limit.
    pub spend_limit_per_day: Option<NonZeroU32>,
    /// The objects that the token may reach, or `None` for every object.
    /// [`ApiTokenService::with_chosen_objects`] names the permissions that they can limit.
    pub resources: Option<CheckedObjects>,
}

impl NewApiToken {
    /// Creates a request for a token with these permissions and this expiry.
    #[must_use]
    pub fn new<I, T>(name: impl Into<String>, permissions: I, expires_at: Timestamp) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        Self {
            name: name.into(),
            expires_at,
            grants: permissions.into_iter().map(Into::into).collect(),
            ask_first: None,
            write_limit_per_day: None,
            spend_limit_per_day: None,
            resources: None,
        }
    }

    /// Limits the token to these objects.
    #[must_use]
    pub fn with_resources(mut self, objects: CheckedObjects) -> Self {
        self.resources = Some(objects);
        self
    }

    /// Makes the token ask the user before each use of exactly these of its permissions.
    #[must_use]
    pub fn with_ask_first<I, T>(mut self, permissions: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        self.ask_first = Some(permissions.into_iter().map(Into::into).collect());
        self
    }

    /// Limits how many writes the token may make on one day in UTC.
    #[must_use]
    pub const fn with_write_limit_per_day(mut self, limit: NonZeroU32) -> Self {
        self.write_limit_per_day = Some(limit);
        self
    }

    /// Limits how much the token may spend on one day in UTC.
    #[must_use]
    pub const fn with_spend_limit_per_day(mut self, limit: NonZeroU32) -> Self {
        self.spend_limit_per_day = Some(limit);
        self
    }
}

/// Row an adapter must persist for a newly issued token.
///
/// `secret_hash` is a SHA-256 digest of the presented token. Store it as
/// opaque bytes and index it; the plaintext is never written. Persist `grants`
/// in the same write, so a token never exists without its grants.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApiTokenRecord {
    /// Stable identifier of the token row.
    pub id: Uuid,
    /// Principal the token acts for.
    pub owner_id: Uuid,
    /// Human-chosen label shown in a token list.
    pub name: String,
    /// SHA-256 digest of the presented token.
    pub secret_hash: Vec<u8>,
    /// Leading characters of the presented token, safe to display.
    pub display_prefix: String,
    /// Validated grants to store in the same write as the digest.
    pub grants: BTreeSet<String>,
    /// Those of `grants` for which the token has to ask the user before each use.
    pub ask_first: BTreeSet<String>,
    /// Most writes on one day in UTC, or `None` for no limit.
    pub write_limit_per_day: Option<NonZeroU32>,
    /// Most units to spend on one day in UTC, or `None` for no limit.
    pub spend_limit_per_day: Option<NonZeroU32>,
    /// The objects that the user chose for the token.
    pub resources: ChosenObjects,
    /// When the token was issued.
    pub created_at: Timestamp,
    /// When the token stops being accepted.
    pub expires_at: Timestamp,
}

/// A validated token ready to insert, created by [`ApiTokenService::prepare`].
///
/// The record is read-only so callers cannot change validated fields before insertion.
/// Custom store adapters can consume it with [`into_record()`](Self::into_record).
///
/// ```compile_fail
/// use baukit_auth::{ApiTokenRecord, PreparedApiToken};
/// fn bypass_validation(record: ApiTokenRecord) -> PreparedApiToken {
///     PreparedApiToken { record }
/// }
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreparedApiToken {
    record: ApiTokenRecord,
}

impl PreparedApiToken {
    /// Returns the validated record without allowing changes.
    #[must_use]
    pub const fn record(&self) -> &ApiTokenRecord {
        &self.record
    }

    /// Transfers the record to a custom store adapter.
    #[must_use]
    pub fn into_record(self) -> ApiTokenRecord {
        self.record
    }

    #[cfg(feature = "sqlx-postgres")]
    pub(crate) fn from_record(mut record: ApiTokenRecord) -> Result<Self, ApiTokenError> {
        record.name = record.name.trim().to_owned();
        validate_token_fields(
            &record.name,
            &record.grants,
            record.expires_at,
            record.created_at,
        )?;
        if !record.ask_first.is_subset(&record.grants) {
            return Err(ApiTokenError::InvalidGrants);
        }
        Ok(Self { record })
    }
}

/// A stored token together with the hash it was looked up by.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredApiToken {
    /// The stored token metadata.
    pub token: ApiToken,
    /// The SHA-256 digest persisted for this token.
    pub secret_hash: Vec<u8>,
}

/// A policy decision that an adapter may safely pass to product API code.
///
/// Codes are bounded snake_case identifiers and detail names are bounded
/// camelCase identifiers, matching the wire names of the error body. Detail values
/// are `u32`, so a rejection cannot carry SQL text, provider messages, or an
/// unbounded payload into a response.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApiTokenPolicyRejection {
    code: String,
    details: BTreeMap<String, u32>,
}

impl ApiTokenPolicyRejection {
    /// Creates a rejection with no numeric details.
    ///
    /// The code must be a non-empty snake_case identifier of at most 64 ASCII
    /// characters.
    ///
    /// # Errors
    ///
    /// Returns [`ApiTokenPolicyRejectionError::InvalidCode`] when `code` is not a
    /// snake_case identifier of 1 to 64 ASCII characters.
    pub fn new(code: impl Into<String>) -> Result<Self, ApiTokenPolicyRejectionError> {
        let code = code.into();
        if !is_valid_policy_identifier(&code, MAX_POLICY_CODE_LENGTH) {
            return Err(ApiTokenPolicyRejectionError::InvalidCode);
        }
        Ok(Self {
            code,
            details: BTreeMap::new(),
        })
    }

    /// Adds or replaces one bounded numeric detail.
    ///
    /// The name is a camelCase identifier of at most 64 ASCII characters: a
    /// lowercase letter followed by letters and digits. A rejection can hold at
    /// most eight distinct details.
    ///
    /// # Errors
    ///
    /// Returns [`ApiTokenPolicyRejectionError::InvalidDetailName`] when `name` is not
    /// a bounded camelCase identifier, and
    /// [`ApiTokenPolicyRejectionError::TooManyDetails`] when adding a ninth detail.
    pub fn with_detail(
        mut self,
        name: impl Into<String>,
        value: u32,
    ) -> Result<Self, ApiTokenPolicyRejectionError> {
        let name = name.into();
        if !is_valid_detail_name(&name) {
            return Err(ApiTokenPolicyRejectionError::InvalidDetailName);
        }
        if !self.details.contains_key(&name) && self.details.len() == MAX_POLICY_DETAIL_COUNT {
            return Err(ApiTokenPolicyRejectionError::TooManyDetails);
        }
        self.details.insert(name, value);
        Ok(self)
    }

    /// Returns the stable product-owned rejection code.
    #[must_use]
    pub fn code(&self) -> &str {
        &self.code
    }

    /// Returns the safe numeric details ordered by name.
    #[must_use]
    pub fn details(&self) -> &BTreeMap<String, u32> {
        &self.details
    }

    /// Returns one numeric detail by name.
    #[must_use]
    pub fn detail(&self, name: &str) -> Option<u32> {
        self.details.get(name).copied()
    }
}

/// Failure raised while constructing a safe policy rejection.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum ApiTokenPolicyRejectionError {
    /// The policy code was empty, too long, or not snake_case.
    #[error("API token policy code must be bounded snake_case")]
    InvalidCode,
    /// A numeric detail name was empty, too long, or not camelCase.
    #[error("API token policy detail name must be bounded camelCase")]
    InvalidDetailName,
    /// More than eight distinct numeric details were added.
    #[error("API token policy rejection cannot contain more than eight details")]
    TooManyDetails,
}

/// Failure returned by a product's [`ApiTokenStore`] adapter.
///
/// `Internal` keeps the error of the adapter as its source, but its display
/// text is generic. `PolicyRejected` contains only validated public data.
#[derive(Clone)]
pub enum ApiTokenStoreError {
    /// The adapter could not complete the operation.
    Internal(Arc<dyn std::error::Error + Send + Sync>),
    /// Product policy rejected the operation with safe structured details.
    PolicyRejected(ApiTokenPolicyRejection),
}

impl ApiTokenStoreError {
    /// Keeps the error of an adapter as the source, without adding it to display text.
    pub fn internal(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Self {
        Self::Internal(Arc::from(error.into()))
    }
}

impl fmt::Display for ApiTokenStoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Internal(_) => "API token store failed",
            Self::PolicyRejected(_) => "API token store policy rejected the operation",
        })
    }
}

/// Shows a database error without the values of a row.
impl fmt::Debug for ApiTokenStoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Internal(error) => formatter
                .debug_tuple("Internal")
                .field(&error_without_values(error.as_ref()))
                .finish(),
            Self::PolicyRejected(rejection) => formatter
                .debug_tuple("PolicyRejected")
                .field(rejection)
                .finish(),
        }
    }
}

impl std::error::Error for ApiTokenStoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Internal(error) => Some(error.as_ref()),
            Self::PolicyRejected(_) => None,
        }
    }
}

/// Storage-neutral port for personal access tokens.
///
/// Baukit owns secret generation, hashing, and expiry checks. The optional
/// `sqlx-postgres` feature provides a PostgreSQL adapter; the ownership join
/// and retention rules stay with the product. An adapter must never persist
/// the plaintext secret, must look tokens up by hash only, and must store a
/// record's grants in the same write as its digest.
pub trait ApiTokenStore: Send + Sync + 'static {
    /// Persists one newly issued token and returns its stored form.
    fn create(
        &self,
        record: ApiTokenRecord,
    ) -> impl Future<Output = Result<ApiToken, ApiTokenStoreError>> + Send;

    /// Returns the token whose stored hash equals `secret_hash`, if any.
    ///
    /// Revoked and expired tokens must still be returned. The service decides
    /// whether they authenticate, so an adapter never encodes that policy. The
    /// stored hash comes back with the token so the service can confirm the
    /// match in constant time rather than trusting the index lookup.
    fn find_by_hash(
        &self,
        secret_hash: &[u8],
    ) -> impl Future<Output = Result<Option<StoredApiToken>, ApiTokenStoreError>> + Send;

    /// Records that a token authenticated a request at `used_at`.
    ///
    /// Concurrent requests may call this out of order. An adapter never replaces
    /// a later instant with an earlier one. It may skip the update while a
    /// transaction holds the row.
    fn touch_last_used(
        &self,
        token_id: Uuid,
        used_at: Timestamp,
    ) -> impl Future<Output = Result<(), ApiTokenStoreError>> + Send;

    /// Revokes one token owned by `owner_id`.
    ///
    /// Returns `false` when the owner has no unrevoked token with that id, so
    /// revoking someone else's token is indistinguishable from a missing one.
    fn revoke(
        &self,
        owner_id: Uuid,
        token_id: Uuid,
        revoked_at: Timestamp,
    ) -> impl Future<Output = Result<bool, ApiTokenStoreError>> + Send;

    /// Lists at most [`MAX_LISTED_API_TOKENS`] tokens of one owner: those that are active at `now`
    /// first, then newest first.
    fn list_for_owner(
        &self,
        owner_id: Uuid,
        now: Timestamp,
    ) -> impl Future<Output = Result<Vec<ApiToken>, ApiTokenStoreError>> + Send;
}

/// Failure raised while issuing, listing, revoking, or verifying a token.
#[derive(Debug, Error)]
pub enum ApiTokenError {
    /// The requested name was empty, longer than 100 characters or held a NUL character.
    #[error("API token name must contain between 1 and 100 characters and no NUL character")]
    InvalidName,
    /// The requested expiry was not in the future or more than 365 days away.
    #[error("API token expiry must be in the future and at most 365 days away")]
    InvalidExpiry,
    /// There was no permission, there were more than 64, or one was not `<resource>:<action>`. Or the
    /// token should ask first for a permission that it lacks or that
    /// [`ApiTokenService::with_ask_first`] does not name.
    #[error("API token needs 1 to 64 permissions of the form <resource>:<action>")]
    InvalidGrants,
    /// The token cannot have the chosen objects.
    #[error(transparent)]
    InvalidResources(#[from] InvalidResources),
    /// No token with that id belongs to the owner.
    #[error("API token was not found")]
    NotFound,
    /// The presented token is malformed, unknown, or revoked.
    ///
    /// The variant carries no detail. A wrong marker, a wrong length, an
    /// unknown hash, and a revoked token are indistinguishable to callers and
    /// to logs, so probing cannot tell a real token id from a fabricated one.
    #[error("API token is invalid")]
    Invalid,
    /// The presented token exists but its expiry has passed.
    #[error("API token has expired")]
    Expired,
    /// Product policy rejected the operation with safe structured details.
    #[error("API token operation was rejected by policy")]
    PolicyRejected(ApiTokenPolicyRejection),
    /// The backing store could not complete the operation.
    ///
    /// The source retains private diagnostics, but this error's display text
    /// never includes them.
    #[error("API token storage failed")]
    Storage(#[source] ApiTokenStoreError),
}

fn map_store_error(error: ApiTokenStoreError) -> ApiTokenError {
    match error {
        ApiTokenStoreError::PolicyRejected(rejection) => ApiTokenError::PolicyRejected(rejection),
        error @ ApiTokenStoreError::Internal(_) => ApiTokenError::Storage(error),
    }
}

fn validate_grants(grants: &BTreeSet<String>) -> Result<(), ApiTokenError> {
    let bounded = (1..=MAX_API_TOKEN_GRANTS).contains(&grants.len());
    if !bounded || !grants.iter().all(|grant| action_of(grant).is_some()) {
        return Err(ApiTokenError::InvalidGrants);
    }
    Ok(())
}

fn validate_token_fields(
    name: &str,
    grants: &BTreeSet<String>,
    expires_at: Timestamp,
    now: Timestamp,
) -> Result<(), ApiTokenError> {
    if name.is_empty() || name.chars().count() > MAX_NAME_LENGTH || check_no_nul(name).is_err() {
        return Err(ApiTokenError::InvalidName);
    }
    if expires_at <= now || expires_at.duration_since(now) > MAX_API_TOKEN_LIFETIME {
        return Err(ApiTokenError::InvalidExpiry);
    }
    validate_grants(grants)
}

fn is_valid_policy_identifier(value: &str, maximum_length: usize) -> bool {
    !value.is_empty()
        && value.len() <= maximum_length
        && !value.starts_with('_')
        && !value.ends_with('_')
        && !value.contains("__")
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn is_valid_detail_name(value: &str) -> bool {
    let mut bytes = value.bytes();
    value.len() <= MAX_POLICY_DETAIL_NAME_LENGTH
        && bytes.next().is_some_and(|first| first.is_ascii_lowercase())
        && bytes.all(|byte| byte.is_ascii_alphanumeric())
}

/// Issues, lists, revokes, and verifies personal access tokens.
///
/// The service is the second inbound credential kind next to OIDC JWTs. It
/// holds no session state, so a clone is cheap and safe to put in Axum state.
///
/// `A` records `api_token_created` and `api_token_revoked` audit entries once the store write
/// succeeds, naming the account `K` resolves; see [`Self::with_audit_events`].
pub struct ApiTokenService<S, A = NoAuditEvents, K = OwnerIdIsSubject, C = SystemClock> {
    store: Arc<S>,
    format: ApiTokenFormat,
    audit: TokenAudit<A, K>,
    askable: Askable,
    narrowable: Narrowable,
    clock: C,
}

impl<S, A: Clone, K: Clone, C: Clone> Clone for ApiTokenService<S, A, K, C> {
    fn clone(&self) -> Self {
        Self {
            store: Arc::clone(&self.store),
            format: self.format.clone(),
            audit: self.audit.clone(),
            askable: self.askable.clone(),
            narrowable: self.narrowable.clone(),
            clock: self.clock.clone(),
        }
    }
}

impl<S, A, K, C> ApiTokenService<S, A, K, C> {
    /// Reads the current time from `clock` in [`Self::issue`], [`Self::prepare`],
    /// [`Self::revoke`] and [`Self::verify`].
    #[must_use]
    pub fn with_clock<D: Clock>(self, clock: D) -> ApiTokenService<S, A, K, D> {
        ApiTokenService {
            store: self.store,
            format: self.format,
            audit: self.audit,
            askable: self.askable,
            narrowable: self.narrowable,
            clock,
        }
    }

    /// Names the permissions for which the user can make a token ask before each use.
    ///
    /// It ignores a permission without the mark of [`Permission::askable`]. Without this call no token
    /// asks.
    #[must_use]
    pub fn with_ask_first(mut self, permissions: &[Permission]) -> Self {
        self.askable = Askable::new(permissions);
        self
    }

    /// Names the permissions that the user can limit to [chosen objects](crate::chosen_objects).
    ///
    /// It ignores a permission without [`Permission::within`]. Without this call no token can be limited.
    #[must_use]
    pub fn with_chosen_objects(mut self, permissions: &[Permission]) -> Self {
        self.narrowable = Narrowable::new(permissions);
        self
    }

    /// Records token creation and revocation through `audit`. A failed audit write fails the
    /// call after the store write; the caller sees an error and no secret. With
    /// `PostgresApiTokenStore`, give the audit events to the store instead: its entry commits with
    /// the change.
    #[must_use]
    pub fn with_audit_events<B: AuditEvents>(self, audit: B) -> ApiTokenService<S, B, K, C> {
        ApiTokenService {
            store: self.store,
            format: self.format,
            audit: TokenAudit {
                events: audit,
                account: self.audit.account,
            },
            askable: self.askable,
            narrowable: self.narrowable,
            clock: self.clock,
        }
    }

    /// Resolves the authentication subject of an owner with `account`, for the principal of
    /// [`ApiTokenVerifier`] and for token audit entries. Set it when owner ids are internal user ids.
    #[must_use]
    pub fn with_audit_account<J: ApiTokenAuditAccount>(
        self,
        account: J,
    ) -> ApiTokenService<S, A, J, C> {
        ApiTokenService {
            store: self.store,
            format: self.format,
            audit: TokenAudit {
                events: self.audit.events,
                account,
            },
            askable: self.askable,
            narrowable: self.narrowable,
            clock: self.clock,
        }
    }
}

impl<S, A, K, C> fmt::Debug for ApiTokenService<S, A, K, C> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ApiTokenService")
            .field("marker", &self.format.marker())
            .finish_non_exhaustive()
    }
}

impl<S: ApiTokenStore> ApiTokenService<S> {
    /// Creates a service issuing tokens with the default marker.
    #[must_use]
    pub fn new(store: Arc<S>) -> Self {
        Self::with_format(store, ApiTokenFormat::default())
    }

    /// Creates a service issuing tokens with a product-specific marker.
    #[must_use]
    pub fn with_format(store: Arc<S>, format: ApiTokenFormat) -> Self {
        Self {
            store,
            format,
            audit: TokenAudit {
                events: NoAuditEvents,
                account: OwnerIdIsSubject,
            },
            askable: Askable::default(),
            narrowable: Narrowable::default(),
            clock: SystemClock,
        }
    }
}

impl<S: ApiTokenStore, A: AuditEvents, K: ApiTokenAuditAccount, C: Clock>
    ApiTokenService<S, A, K, C>
{
    /// Returns the token format this service issues and accepts.
    #[must_use]
    pub fn format(&self) -> &ApiTokenFormat {
        &self.format
    }

    /// Issues one token for `owner_id`, returning its secret exactly once.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::issue_at`] at the time of the service clock.
    pub async fn issue(
        &self,
        owner_id: Uuid,
        request: NewApiToken,
    ) -> Result<IssuedApiToken, ApiTokenError> {
        self.issue_at(owner_id, request, self.clock.now()).await
    }

    /// Issues one token as of an explicit instant.
    ///
    /// # Errors
    ///
    /// Returns the validation errors of [`Self::prepare_at`]. A store failure maps
    /// to [`ApiTokenError::Storage`] and a store policy rejection to
    /// [`ApiTokenError::PolicyRejected`].
    pub async fn issue_at(
        &self,
        owner_id: Uuid,
        request: NewApiToken,
        now: Timestamp,
    ) -> Result<IssuedApiToken, ApiTokenError> {
        let (prepared, generated) = self.prepare_at(owner_id, request, now)?;
        let token = self
            .store
            .create(prepared.into_record())
            .await
            .map_err(map_store_error)?;
        self.audit
            .record(TokenChange::Created(&token), owner_id, token.id, now)
            .await?;
        Ok(IssuedApiToken {
            token,
            secret: generated.into_secret(),
        })
    }

    /// Validates and prepares a token without writing to the store.
    ///
    /// Persist the record with your adapter or `insert_api_token` inside your
    /// transaction. Return the generated secret only after the write commits.
    /// Store policy, including the PostgreSQL adapter's active token limit,
    /// does not run here. Enforce your limits in the same transaction as the insert.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::prepare_at`] at the time of the service clock.
    pub fn prepare(
        &self,
        owner_id: Uuid,
        request: NewApiToken,
    ) -> Result<(PreparedApiToken, GeneratedApiToken), ApiTokenError> {
        self.prepare_at(owner_id, request, self.clock.now())
    }

    /// Prepares a token as of an explicit instant without writing to the store.
    ///
    /// # Errors
    ///
    /// Returns [`ApiTokenError::InvalidName`] when the trimmed name is empty,
    /// longer than 100 characters or holds a NUL character,
    /// [`ApiTokenError::InvalidExpiry`] when `expires_at` is not after `now`
    /// or more than [`MAX_API_TOKEN_LIFETIME`] after it,
    /// [`ApiTokenError::InvalidGrants`] for an empty or invalid permission set,
    /// [`ApiTokenError::InvalidResources`] for objects that the token cannot be limited to,
    /// and [`ApiTokenError::Storage`] when the system CSPRNG fails.
    pub fn prepare_at(
        &self,
        owner_id: Uuid,
        request: NewApiToken,
        now: Timestamp,
    ) -> Result<(PreparedApiToken, GeneratedApiToken), ApiTokenError> {
        let name = request.name.trim();
        validate_token_fields(name, &request.grants, request.expires_at, now)?;
        let ask_first = self.asks_first(request.ask_first, &request.grants)?;
        let resources = self
            .narrowable
            .chosen_for(request.resources, &request.grants)?;

        let generated = self.format.generate_secret()?;
        Ok((
            PreparedApiToken {
                record: ApiTokenRecord {
                    id: Uuid::now_v7(),
                    owner_id,
                    name: name.to_owned(),
                    secret_hash: generated.secret_hash().to_vec(),
                    display_prefix: generated.display_prefix().to_owned(),
                    grants: request.grants,
                    ask_first,
                    write_limit_per_day: request.write_limit_per_day,
                    spend_limit_per_day: request.spend_limit_per_day,
                    resources,
                    created_at: now,
                    expires_at: request.expires_at,
                },
            },
            generated,
        ))
    }

    fn asks_first(
        &self,
        chosen: Option<BTreeSet<String>>,
        permissions: &BTreeSet<String>,
    ) -> Result<BTreeSet<String>, ApiTokenError> {
        let Some(chosen) = chosen else {
            return Ok(self
                .askable
                .started(ASK_FIRST_DEFAULTS.api_tokens, permissions));
        };
        if self.askable.allow(&chosen, permissions) {
            Ok(chosen)
        } else {
            Err(ApiTokenError::InvalidGrants)
        }
    }

    /// Lists at most [`MAX_LISTED_API_TOKENS`] tokens of one owner, active ones first, then newest
    /// first.
    ///
    /// # Errors
    ///
    /// Returns [`ApiTokenError::Storage`] when the store fails, or
    /// [`ApiTokenError::PolicyRejected`] when store policy rejects the listing.
    pub async fn list_for_owner(&self, owner_id: Uuid) -> Result<Vec<ApiToken>, ApiTokenError> {
        self.store
            .list_for_owner(owner_id, self.clock.now())
            .await
            .map_err(map_store_error)
    }

    /// Revokes one token owned by `owner_id`.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::revoke_at`] at the time of the service clock.
    pub async fn revoke(&self, owner_id: Uuid, token_id: Uuid) -> Result<(), ApiTokenError> {
        self.revoke_at(owner_id, token_id, self.clock.now()).await
    }

    /// Revokes one token as of an explicit instant.
    ///
    /// # Errors
    ///
    /// Returns [`ApiTokenError::NotFound`] when `owner_id` owns no token `token_id`
    /// that the store revoked. Store failures map to [`ApiTokenError::Storage`] or
    /// [`ApiTokenError::PolicyRejected`].
    pub async fn revoke_at(
        &self,
        owner_id: Uuid,
        token_id: Uuid,
        now: Timestamp,
    ) -> Result<(), ApiTokenError> {
        let revoked = self
            .store
            .revoke(owner_id, token_id, now)
            .await
            .map_err(map_store_error)?;
        if revoked {
            self.audit
                .record(TokenChange::Revoked, owner_id, token_id, now)
                .await
        } else {
            Err(ApiTokenError::NotFound)
        }
    }

    /// Verifies a presented token and records the use.
    ///
    /// Returns the owning token on success. Malformed, unknown, and revoked
    /// tokens all fail as [`ApiTokenError::Invalid`]; an expired token is
    /// reported separately so a client can be told to reissue, and its last-use
    /// timestamp is left untouched.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::verify_at`] at the time of the service clock.
    pub async fn verify(&self, presented: &str) -> Result<ApiToken, ApiTokenError> {
        self.verify_at(presented, self.clock.now()).await
    }

    /// Verifies a presented token as of an explicit instant.
    ///
    /// # Errors
    ///
    /// Returns [`ApiTokenError::Invalid`] for a malformed, unknown, or revoked token
    /// and [`ApiTokenError::Expired`] when its expiry is at or before `now`. Store
    /// failures during lookup or the last-use update map to
    /// [`ApiTokenError::Storage`] or [`ApiTokenError::PolicyRejected`].
    pub async fn verify_at(
        &self,
        presented: &str,
        now: Timestamp,
    ) -> Result<ApiToken, ApiTokenError> {
        if !self.format.is_well_formed(presented) {
            return Err(ApiTokenError::Invalid);
        }
        let presented_hash = hash_api_token(presented);
        let stored = self
            .store
            .find_by_hash(&presented_hash)
            .await
            .map_err(map_store_error)?
            .ok_or(ApiTokenError::Invalid)?;
        if !constant_time_eq(&stored.secret_hash, &presented_hash) {
            return Err(ApiTokenError::Invalid);
        }
        let token = stored.token;
        if token.revoked_at.is_some() {
            return Err(ApiTokenError::Invalid);
        }
        if token.expires_at.is_some_and(|expiry| expiry <= now) {
            return Err(ApiTokenError::Expired);
        }
        self.store
            .touch_last_used(token.id, now)
            .await
            .map_err(map_store_error)?;
        Ok(token)
    }
}

#[cfg(test)]
mod clock_tests;
#[cfg(test)]
mod mismatched_hash_tests;
#[cfg(test)]
mod tests;
