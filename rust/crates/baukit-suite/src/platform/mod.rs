//! Service-level hub notifications, offline entitlement tickets, credits and
//! organization summaries.
//!
//! Enable `platform` for HTTP, memory adapters and ticket verification. Add
//! `postgres` for durable receipts and entitlement snapshots. These do not use
//! peer links or require user consent. The v1 wire names remain unchanged.

mod cache;
mod config;
mod credits;
mod erasure_receipt;
#[cfg(feature = "postgres")]
mod event_writes;
mod events;
mod hub;
mod hub_request;
#[cfg(feature = "hub-stand-in")]
pub mod hub_stand_in;
mod hub_token;
mod inbound_schema;
#[cfg(feature = "postgres")]
mod inbox_trace;
mod known_subjects;
#[cfg(feature = "member-copy")]
pub mod member_copy;
mod membership_trace;
mod memory;
mod organizations;
mod plan;
mod plan_catalog;
mod plan_http;
mod plan_organization;
#[cfg(feature = "postgres")]
mod postgres;
mod preferences;
mod receiver;
mod tickets;

pub use cache::*;
pub use config::PlatformConfig;
pub use credits::*;
pub use erasure_receipt::deliver_erasure_receipt;
#[cfg(feature = "postgres")]
pub use event_writes::{EventWriteGuard, SubjectAccounts, SubjectWrites};
pub use events::*;
pub use hub::*;
#[cfg(feature = "postgres")]
pub use inbox_trace::SuiteInboxTrace;
pub use known_subjects::{Acknowledge, KnownSubjectLookup, KnownSubjects};
pub use membership_trace::{MembershipHubTrace, MembershipTrace, MembershipTraceError};
pub use memory::InMemoryPlatformInbox;
pub use organizations::*;
pub use plan::*;
pub use plan_catalog::*;
pub use plan_http::*;
pub use plan_organization::*;
#[cfg(feature = "postgres")]
pub use postgres::{
    PLATFORM_MIGRATION_SQL, PostgresEntitlementCache, PostgresPlatformInbox, purges,
};
pub use preferences::{AccountPreferences, AccountQuietHours, HubPreferences};
pub use receiver::*;
pub use tickets::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum PlatformError {
    #[error("platform_unavailable")]
    Unavailable,
    #[error("platform_event_invalid")]
    Invalid,
    #[error("platform_event_id_conflict")]
    EventIdConflict,
}

/// A handler's database writes can share the inbox receipt transaction.
/// External calls and memory adapters must tolerate replay after a failed attempt.
pub struct EventContext<'a> {
    #[cfg(feature = "postgres")]
    connection: Option<&'a mut sqlx::PgConnection>,
    marker: std::marker::PhantomData<&'a ()>,
}
impl<'a> EventContext<'a> {
    /// A context for an inbox without a shared database transaction.
    pub fn detached() -> Self {
        Self {
            #[cfg(feature = "postgres")]
            connection: None,
            marker: std::marker::PhantomData,
        }
    }
    /// Wrap the connection owned by the caller's receipt transaction.
    #[cfg(feature = "postgres")]
    pub fn with_postgres(connection: &'a mut sqlx::PgConnection) -> Self {
        Self {
            connection: Some(connection),
            marker: std::marker::PhantomData,
        }
    }
    #[cfg(feature = "postgres")]
    pub fn postgres(&mut self) -> Option<&mut sqlx::PgConnection> {
        self.connection.as_deref_mut()
    }
}

pub trait PlatformEventHandler: Send + Sync + 'static {
    /// The handler `prepare` returns. Handlers that never prepare use [`Unprepared`].
    type Prepared: PlatformEventHandler;
    /// Perform network work before claiming the receipt or opening a transaction.
    /// When present, the returned handler applies the prepared result instead.
    ///
    /// Return the result and write it in [`Self::handle`]. The hub sends an event again when the
    /// answer takes too long, so a slow first attempt can still be in here after a second one
    /// committed the receipt. A write in here then replaces the newer state. If a write cannot
    /// wait for `handle`, compare a revision under a lock of the row first.
    fn prepare(
        &self,
        _event: &PlatformEvent,
    ) -> impl Future<Output = Result<Option<Self::Prepared>, PlatformError>> + Send {
        async move { Ok(None) }
    }
    /// Prepare using the receiver's request time. Custom handlers that do not
    /// need a clock can keep implementing `prepare` alone.
    /// Overrides must also override `prepare` and delegate to `prepare_at`,
    /// so inboxes calling `prepare` directly use the same preparation.
    fn prepare_at(
        &self,
        event: &PlatformEvent,
        _now: jiff::Timestamp,
    ) -> impl Future<Output = Result<Option<Self::Prepared>, PlatformError>> + Send {
        async move { self.prepare(event).await }
    }
    /// Return `Unavailable` for a retry, or `Invalid` for permanent rejection.
    /// Use `context.postgres()` for writes that must commit with the receipt, and
    /// `EventWriteGuard::lock` for rows that belong to a person.
    /// Return its database errors. After one, the inbox answers `Unavailable` and the hub sends
    /// the event again, also when the handler returned `Ok`.
    /// Never send `COMMIT` or `ROLLBACK` as SQL text: the inbox does not notice it.
    fn handle(
        &self,
        event: &PlatformEvent,
        context: &mut EventContext<'_>,
    ) -> impl Future<Output = Result<(), PlatformError>> + Send;
}

/// The prepared handler type of a handler without preparation.
pub enum Unprepared {}
impl PlatformEventHandler for Unprepared {
    type Prepared = Self;
    async fn handle(
        &self,
        _: &PlatformEvent,
        _: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        match *self {}
    }
}

/// The prepared handler of a decorator: its own, or the one its next handler prepared.
pub enum ChainedPrepared<A, B> {
    Own(A),
    Next(B),
}
impl<A: PlatformEventHandler, B: PlatformEventHandler> PlatformEventHandler
    for ChainedPrepared<A, B>
{
    type Prepared = Unprepared;
    async fn handle(
        &self,
        event: &PlatformEvent,
        context: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        match self {
            Self::Own(handler) => handler.handle(event, context).await,
            Self::Next(handler) => handler.handle(event, context).await,
        }
    }
}

/// One of two handlers, picked at startup, such as an entitlement handler in hub
/// mode and the product handler alone in standalone mode.
pub enum EitherHandler<A, B> {
    Left(A),
    Right(B),
}
impl<A: PlatformEventHandler, B: PlatformEventHandler> PlatformEventHandler
    for EitherHandler<A, B>
{
    type Prepared = ChainedPrepared<A::Prepared, B::Prepared>;
    async fn prepare(
        &self,
        event: &PlatformEvent,
    ) -> Result<Option<Self::Prepared>, PlatformError> {
        Ok(match self {
            Self::Left(handler) => handler.prepare(event).await?.map(ChainedPrepared::Own),
            Self::Right(handler) => handler.prepare(event).await?.map(ChainedPrepared::Next),
        })
    }
    async fn prepare_at(
        &self,
        event: &PlatformEvent,
        now: jiff::Timestamp,
    ) -> Result<Option<Self::Prepared>, PlatformError> {
        Ok(match self {
            Self::Left(handler) => handler
                .prepare_at(event, now)
                .await?
                .map(ChainedPrepared::Own),
            Self::Right(handler) => handler
                .prepare_at(event, now)
                .await?
                .map(ChainedPrepared::Next),
        })
    }
    async fn handle(
        &self,
        event: &PlatformEvent,
        context: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        match self {
            Self::Left(handler) => handler.handle(event, context).await,
            Self::Right(handler) => handler.handle(event, context).await,
        }
    }
}

/// Applies `prepared` when the handler prepared one, otherwise `handler` itself.
/// A custom [`PlatformInbox`] calls it inside its receipt write.
///
/// # Errors
///
/// The errors of the handler that runs.
pub async fn handle_prepared<H: PlatformEventHandler>(
    handler: &H,
    prepared: Option<&H::Prepared>,
    event: &PlatformEvent,
    context: &mut EventContext<'_>,
) -> Result<(), PlatformError> {
    match prepared {
        Some(prepared) => prepared.handle(event, context).await,
        None => handler.handle(event, context).await,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReceiptOutcome {
    Applied,
    Duplicate,
}

pub trait PlatformInbox: Send + Sync + 'static {
    /// Serialize concurrent receipt of an event ID, reject a changed body and
    /// call `handler.prepare` before opening the receipt transaction, and record
    /// completion only after the selected handler succeeds. Unknown types are
    /// recorded without calling the handler. Cancellation must release the claim.
    fn receive<H: PlatformEventHandler>(
        &self,
        event: &PlatformEvent,
        body_hash: [u8; 32],
        handler: &H,
    ) -> impl Future<Output = Result<ReceiptOutcome, PlatformError>> + Send;
}
