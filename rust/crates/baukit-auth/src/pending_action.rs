//! Actions of agents that wait until the user approves them.
//!
//! The user can turn on "ask me first" for a permission of an API token or of a connected OAuth
//! client, see [`ask_first`](crate::ask_first). A handler whose route has the rule
//! [`Access::AsksFirst`](crate::access::Access::AsksFirst) then checks
//! [`Caller::asks_first`](crate::access::Caller::asks_first), stores a [`NewPendingAction`] and answers
//! with the [`ApprovalRequired`] of the stored action. Routes for the user's own session list, approve
//! and reject what waits.
//!
//! The approval runs the action in one transaction, as the agent that asked and with nothing but the
//! permissions of the action. `PostgresPendingActionStore` holds that transaction, and the product's
//! `ActionRunner` writes inside it.
//!
//! ```
//! use baukit_auth::{
//!     access::{Caller, Permission},
//!     pending_action::{ApprovalRequired, NewPendingAction, PendingActionError, PendingActionStore},
//! };
//! use serde_json::json;
//! use uuid::Uuid;
//!
//! const NOTES_DELETE: Permission = Permission::new("notes:delete").askable();
//!
//! async fn ask_to_delete(
//!     store: &impl PendingActionStore,
//!     caller: &Caller,
//!     owner_id: Uuid,
//!     note_id: Uuid,
//!     version: i64,
//! ) -> Result<ApprovalRequired, PendingActionError> {
//!     let payload = json!({"noteId": note_id, "version": version});
//!     let question =
//!         NewPendingAction::new(owner_id, caller, "note.delete", &[NOTES_DELETE], payload)?
//!             .about(&note_id.to_string());
//!     Ok(ApprovalRequired::new(&store.ask(question).await?, caller))
//! }
//! ```

use std::{collections::BTreeSet, fmt, future::Future};

use aws_lc_rs::digest;
use baukit_audit::{Code, Via};
use baukit_core::limits::check_no_nul;
use jiff::{SignedDuration, Timestamp};
use serde_json::Value;
use uuid::Uuid;

use crate::access::{Caller, Permission};

mod answer;
mod error;
#[cfg(feature = "sqlx-postgres")]
mod postgres;

pub use answer::{APPROVAL_REQUIRED_CODE, ApprovalRequired};
pub use error::{
    ACTION_DECIDED_CODE, ACTION_OUTDATED_CODE, ACTION_REJECTED_CODE, NewPendingActionError,
    PendingActionError, PendingActionStoreError, TOO_MANY_PENDING_ACTIONS_CODE,
};
#[cfg(feature = "sqlx-postgres")]
pub(crate) use postgres::purges;
#[cfg(feature = "sqlx-postgres")]
pub use postgres::{
    ActionRun, ActionRunner, PostgresPendingActionStore, SendClaim, claim_approved_send,
    erase_owner_pending_actions, purge_pending_actions, recheck_approved_send, record_refused_send,
    repeat_approved_send,
};

/// Reference PostgreSQL schema of [`PostgresPendingActionStore`] and of the `ask_first` columns.
///
/// Copy it into a product migration after the tables of API tokens and client grants, and add the
/// owner foreign key with `ON DELETE CASCADE`, as the header of the file describes.
#[cfg(feature = "sqlx-postgres")]
pub const POSTGRES_PENDING_ACTIONS_MIGRATION_SQL: &str =
    include_str!("../migrations/0009_baukit_auth_pending_actions.sql");

/// How long an action waits for the user: 24 hours.
pub const PENDING_ACTION_LIFETIME: SignedDuration = SignedDuration::from_hours(24);
/// How long the same question of a credential is refused after the user rejected it: 24 hours.
pub const REJECTED_QUESTION_PAUSE: SignedDuration = SignedDuration::from_hours(24);
/// Most actions of one credential that wait at the same time.
pub const MAX_OPEN_PENDING_ACTIONS: usize = 20;
/// Longest payload of an action, in bytes of JSON.
pub const MAX_PENDING_ACTION_PAYLOAD: usize = 65_536;
/// Most actions that [`PendingActionStore::list_for_owner`] returns.
pub const MAX_LISTED_PENDING_ACTIONS: usize = 200;
const MAX_ACTION_PERMISSIONS: usize = 64;

/// What became of an action.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PendingActionState {
    /// It waits for the user.
    Pending,
    /// The user approved it, and it ran. A send can still be refused, see
    /// [`PendingAction::refused_send`].
    Done,
    /// The user rejected it.
    Rejected,
    /// It expired, the connection that asked ended, or the agent asked anew about the same object.
    Cancelled,
}

impl PendingActionState {
    /// Returns the stored and transmitted text.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Done => "done",
            Self::Rejected => "rejected",
            Self::Cancelled => "cancelled",
        }
    }

    #[cfg(feature = "sqlx-postgres")]
    fn parse(text: &str) -> Option<Self> {
        [Self::Pending, Self::Done, Self::Rejected, Self::Cancelled]
            .into_iter()
            .find(|state| state.as_str() == text)
    }
}

/// The job of an approved action did not send it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RefusedSend {
    /// When the job gave up.
    pub at: Timestamp,
    /// Why, such as `grant_required` for a connection that the user revoked after the approval.
    pub code: String,
}

/// A stored action of an agent.
#[derive(Clone, Eq, PartialEq)]
pub struct PendingAction {
    /// Identifies the action. Use it as the idempotency key of a job that the approval starts.
    pub id: Uuid,
    /// Account the action belongs to.
    pub owner_id: Uuid,
    /// The API token or OAuth client that asked.
    pub via: Via,
    /// Which action of the product it is, such as `note.delete`.
    pub kind: String,
    /// Permissions that the action uses.
    pub permissions: BTreeSet<String>,
    /// What the product needs to run it. A decided action has none.
    pub payload: Option<Value>,
    /// When the agent asked.
    pub created_at: Timestamp,
    /// When the question ends without an answer.
    pub expires_at: Timestamp,
    /// When it was approved, rejected or cancelled.
    pub decided_at: Option<Timestamp>,
    /// What became of it.
    pub state: PendingActionState,
    /// Why the job of an approved action did not send it, if so.
    pub refused_send: Option<RefusedSend>,
}

/// Shows whether there is a payload, but not what the agent wrote into it.
impl fmt::Debug for PendingAction {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PendingAction")
            .field("id", &self.id)
            .field("owner_id", &self.owner_id)
            .field("via", &self.via)
            .field("kind", &self.kind)
            .field("permissions", &self.permissions)
            .field("payload", &self.payload.as_ref().map(|_| "[REDACTED]"))
            .field("created_at", &self.created_at)
            .field("expires_at", &self.expires_at)
            .field("decided_at", &self.decided_at)
            .field("state", &self.state)
            .field("refused_send", &self.refused_send)
            .finish()
    }
}

impl PendingAction {
    /// Returns whether the action still waits for the user at `now`.
    #[must_use]
    pub fn is_open_at(&self, now: Timestamp) -> bool {
        self.state == PendingActionState::Pending && self.expires_at > now
    }

    /// Decides whether the user can still approve or reject the action at `now`.
    ///
    /// Every [`PendingActionStore`] uses it, with the row locked.
    ///
    /// # Errors
    ///
    /// Returns [`PendingActionError::Decided`] with the final state. An expired action counts as
    /// cancelled, also before the purge writes that.
    pub fn check_open_at(&self, now: Timestamp) -> Result<(), PendingActionError> {
        if self.is_open_at(now) {
            return Ok(());
        }
        Err(PendingActionError::Decided(match self.state {
            PendingActionState::Pending => PendingActionState::Cancelled,
            state => state,
        }))
    }

    /// Returns the action after a decision at `now`, which drops the payload.
    #[must_use]
    pub fn decided(self, state: PendingActionState, now: Timestamp) -> Self {
        Self {
            payload: None,
            decided_at: Some(now),
            state,
            ..self
        }
    }
}

/// An action that an agent wants to run, checked and ready to store.
#[derive(Clone, Eq, PartialEq)]
pub struct NewPendingAction {
    owner_id: Uuid,
    via: Via,
    kind: String,
    permissions: BTreeSet<String>,
    payload: Value,
    payload_hash: [u8; digest::SHA256_OUTPUT_LEN],
    object_hash: Option<[u8; digest::SHA256_OUTPUT_LEN]>,
}

/// Shows what asks for what, but not the payload.
impl fmt::Debug for NewPendingAction {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("NewPendingAction")
            .field("owner_id", &self.owner_id)
            .field("via", &self.via)
            .field("kind", &self.kind)
            .field("permissions", &self.permissions)
            .finish_non_exhaustive()
    }
}

impl NewPendingAction {
    /// Takes what `caller` wants to do for the account `owner_id`.
    ///
    /// `kind` names the action within the product, such as `note.delete`: 1 to 64 bytes of `a-z`,
    /// `0-9` and `._:-`. `needed` are the permissions of the route. `payload` is all that the product
    /// needs to run the action later. Put the version of the object into it, so the approval of an
    /// object that changed since runs nothing. An agent that asks twice for the same gets the same
    /// action.
    ///
    /// # Errors
    ///
    /// Returns [`NewPendingActionError`] when `caller` is no agent with a credential in the tables of
    /// this crate, and for a
    /// malformed kind, no or too many permissions, and a payload above [`MAX_PENDING_ACTION_PAYLOAD`]
    /// or with a NUL character.
    pub fn new(
        owner_id: Uuid,
        caller: &Caller,
        kind: &str,
        needed: &[Permission],
        payload: Value,
    ) -> Result<Self, NewPendingActionError> {
        let via = caller
            .via()
            .filter(|via| matches!(via, Via::ApiToken(_) | Via::OauthClient(_)))
            .ok_or(NewPendingActionError::NoCredential)?;
        if !caller.has_stored_credential() {
            return Err(NewPendingActionError::OwnTokenTable);
        }
        if Code::new(kind).is_err() {
            return Err(NewPendingActionError::InvalidKind);
        }
        if !(1..=MAX_ACTION_PERMISSIONS).contains(&needed.len()) {
            return Err(NewPendingActionError::InvalidPermissions);
        }
        let permissions: BTreeSet<_> = needed
            .iter()
            .map(|permission| permission.as_str().to_owned())
            .collect();
        let hashed = serde_json::to_vec(&(kind, &permissions, &payload))
            .map_err(|_| NewPendingActionError::InvalidPayload)?;
        if stored_length(&payload) > MAX_PENDING_ACTION_PAYLOAD || !is_storable(&payload) {
            return Err(NewPendingActionError::InvalidPayload);
        }
        Ok(Self {
            owner_id,
            via,
            kind: kind.to_owned(),
            permissions,
            payload,
            payload_hash: sha256(&[&hashed]),
            object_hash: None,
        })
    }

    /// Names the object that the action changes, such as the id of a note.
    ///
    /// A new question then cancels an older open one of the same credential with the same kind and
    /// object, so that a changed object waits once and not once per version. The store keeps a digest.
    #[must_use]
    pub fn about(mut self, object: &str) -> Self {
        self.object_hash = Some(sha256(&[self.kind.as_bytes(), b"\0", object.as_bytes()]));
        self
    }

    /// Returns the account of the action.
    #[must_use]
    pub const fn owner_id(&self) -> Uuid {
        self.owner_id
    }

    /// Returns the credential that asks.
    #[must_use]
    pub const fn via(&self) -> Via {
        self.via
    }

    /// Returns the SHA-256 digest of the kind, the permissions and the payload. Two open actions of one
    /// credential never have the same.
    #[must_use]
    pub const fn payload_hash(&self) -> &[u8; digest::SHA256_OUTPUT_LEN] {
        &self.payload_hash
    }

    /// Returns the SHA-256 digest of the kind and of the object in [`about`](Self::about).
    #[must_use]
    pub const fn object_hash(&self) -> Option<&[u8; digest::SHA256_OUTPUT_LEN]> {
        self.object_hash.as_ref()
    }

    /// Returns the action as a store keeps it when the agent asks at `now`.
    #[must_use]
    pub fn into_action(self, id: Uuid, now: Timestamp) -> PendingAction {
        PendingAction {
            id,
            owner_id: self.owner_id,
            via: self.via,
            kind: self.kind,
            permissions: self.permissions,
            payload: Some(self.payload),
            created_at: now,
            expires_at: now + PENDING_ACTION_LIFETIME,
            decided_at: None,
            state: PendingActionState::Pending,
            refused_send: None,
        }
    }
}

fn sha256(parts: &[&[u8]]) -> [u8; digest::SHA256_OUTPUT_LEN] {
    let mut context = digest::Context::new(&digest::SHA256);
    for part in parts {
        context.update(part);
    }
    let mut hash = [0; digest::SHA256_OUTPUT_LEN];
    hash.copy_from_slice(context.finish().as_ref());
    hash
}

/// The bytes of `payload` as PostgreSQL writes a `jsonb` value: with a space after each `:` and `,`.
fn stored_length(payload: &Value) -> usize {
    let separators = |count: usize| 2 * count.saturating_sub(1);
    match payload {
        Value::Array(items) => {
            2 + separators(items.len()) + items.iter().map(stored_length).sum::<usize>()
        }
        Value::Object(fields) => {
            let fields_length: usize = fields
                .iter()
                .map(|(name, value)| text_length(name) + 2 + stored_length(value))
                .sum();
            2 + separators(fields.len()) + fields_length
        }
        Value::String(text) => text_length(text),
        other => other.to_string().len(),
    }
}

fn text_length(text: &str) -> usize {
    Value::from(text).to_string().len()
}

/// PostgreSQL stores no NUL character in `jsonb`, and it writes a number with an exponent out in full.
fn is_storable(payload: &Value) -> bool {
    match payload {
        Value::Array(items) => items.iter().all(is_storable),
        Value::Object(fields) => fields
            .iter()
            .all(|(name, value)| check_no_nul(name).is_ok() && is_storable(value)),
        Value::String(text) => check_no_nul(text).is_ok(),
        Value::Number(number) => !number.is_f64() || !number.to_string().contains('e'),
        Value::Null | Value::Bool(_) => true,
    }
}

/// Storage port for the actions that wait for the user.
///
/// Each method names the owner and answers for an action of another account as for a missing one. The
/// adapter reads the clock itself, once it holds its locks. The methods that answer the user take the
/// [`Caller`] of the request and refuse everything but a session with
/// [`PendingActionError::PermissionDenied`]. They cannot see whether that session belongs to
/// `owner_id`, so pass the account of the same request.
pub trait PendingActionStore: Send + Sync + 'static {
    /// Stores a question, or returns the open action of the same credential that asks the same.
    ///
    /// It first closes the expired actions of the credential, and the open ones with the same
    /// [object](NewPendingAction::about). It answers [`PendingActionError::Rejected`] when the user
    /// rejected the same question less than [`REJECTED_QUESTION_PAUSE`] ago, and
    /// [`PendingActionError::TooMany`] when [`MAX_OPEN_PENDING_ACTIONS`] others wait.
    fn ask(
        &self,
        action: NewPendingAction,
    ) -> impl Future<Output = Result<PendingAction, PendingActionError>> + Send;

    /// Lists at most [`MAX_LISTED_PENDING_ACTIONS`] actions of one account: the open ones first, then
    /// the decided ones, each newest first.
    ///
    /// An action whose credential ended is not among the open ones, because nobody can approve it.
    fn list_for_owner(
        &self,
        reader: &Caller,
        owner_id: Uuid,
    ) -> impl Future<Output = Result<Vec<PendingAction>, PendingActionError>> + Send;

    /// Returns every stored action of one account for its data export, oldest first.
    ///
    /// It has no limit and leaves nothing out, so an action that nobody can approve any more is there
    /// too, with its payload until the purge drops that.
    fn export_for_owner(
        &self,
        owner_id: Uuid,
    ) -> impl Future<Output = Result<Vec<PendingAction>, PendingActionError>> + Send;

    /// Runs an action, once, and returns it as done.
    ///
    /// `approver` has to be the user's own session, and it needs each permission of the action now. So a
    /// user who lost a right since the question cannot use it through the agent. The action runs only
    /// while the credential that asked is alive and allows it. A credential that ended cancels the
    /// action, whether or not the object changed. After [`PendingActionError::LimitReached`], [`PendingActionError::PermissionDenied`] and
    /// [`PendingActionError::Outdated`] it still waits.
    fn approve(
        &self,
        approver: &Caller,
        owner_id: Uuid,
        action_id: Uuid,
    ) -> impl Future<Output = Result<PendingAction, PendingActionError>> + Send;

    /// Rejects an open action and returns it.
    fn reject(
        &self,
        decider: &Caller,
        owner_id: Uuid,
        action_id: Uuid,
    ) -> impl Future<Output = Result<PendingAction, PendingActionError>> + Send;
}

#[cfg(test)]
mod tests;
