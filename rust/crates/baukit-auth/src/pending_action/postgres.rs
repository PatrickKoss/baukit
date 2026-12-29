use baukit_audit::Via;
use baukit_core::{
    clock::{Clock, SystemClock},
    error_text::database_error_without_values,
    savepoint::{lend_transaction, take_back_transaction},
};
use jiff::Timestamp;
use jiff_sqlx::{Timestamp as SqlTimestamp, ToSqlx};
use serde_json::Value;
use sqlx::{PgConnection, PgPool, Postgres, Row as _, Transaction, postgres::PgRow};
use uuid::Uuid;

use super::{
    MAX_LISTED_PENDING_ACTIONS, MAX_OPEN_PENDING_ACTIONS, NewPendingAction, PendingAction,
    PendingActionError, PendingActionState, PendingActionStore, PendingActionStoreError,
    REJECTED_QUESTION_PAUSE, RefusedSend,
};
use crate::{
    access::{Caller, Touches},
    client_grant::{
        RecheckError,
        recheck::{Approval, Held, Work, hold, recheck_work},
    },
};

mod cleanup;
mod runner;
mod send;

pub(crate) use cleanup::purges;
pub use cleanup::{erase_owner_pending_actions, purge_pending_actions};
pub use runner::{ActionRun, ActionRunner};
pub use send::{
    SendClaim, claim_approved_send, recheck_approved_send, record_refused_send,
    repeat_approved_send,
};

const CREDENTIAL_LOCK_NAMESPACE: &str = "baukit_auth.pending_actions:";
const OAUTH_CLIENT: &str = "oauth_client";
const API_TOKEN: &str = "api_token";

macro_rules! action_columns {
    () => {
        "id, owner_id, via_kind, credential_id, kind, permissions, payload, created_at, expires_at, decided_at, state, refused_at, refusal"
    };
}

/// PostgreSQL [`PendingActionStore`] over the table in
/// [`POSTGRES_PENDING_ACTIONS_MIGRATION_SQL`](super::POSTGRES_PENDING_ACTIONS_MIGRATION_SQL).
///
/// `R` runs an approved action. The approval takes its locks in this order: what
/// [`ActionRunner::begin`] takes, the row of the action, the product's own rows, the credential that
/// asked, and the audit entries last. An erasure deletes the actions before the product's rows, with
/// [`erase_owner_pending_actions`].
///
/// ```
/// use baukit_auth::{
///     access::Caller,
///     pending_action::{
///         ActionRun, ActionRunner, PendingAction, PendingActionStoreError,
///         PostgresPendingActionStore,
///     },
/// };
/// use jiff::Timestamp;
/// use sqlx::{PgConnection, PgPool, Postgres, Transaction};
/// use uuid::Uuid;
///
/// struct Notes;
///
/// impl ActionRunner for Notes {
///     type Done = Uuid;
///
///     async fn begin(
///         &self,
///         pool: &PgPool,
///     ) -> Result<Transaction<'static, Postgres>, PendingActionStoreError> {
///         // With account erasure, call `baukit_erasure::begin_fenced_write` here.
///         pool.begin().await.map_err(PendingActionStoreError::new)
///     }
///
///     async fn run_in(
///         &self,
///         transaction: &mut Transaction<'_, Postgres>,
///         _caller: &Caller,
///         action: &PendingAction,
///     ) -> Result<ActionRun<Uuid>, PendingActionStoreError> {
///         let payload = action.payload.as_ref();
///         let note_id: Option<Uuid> = payload
///             .and_then(|payload| payload.get("noteId")?.as_str()?.parse().ok());
///         let version = payload.and_then(|payload| payload.get("version")?.as_i64());
///         let deleted = sqlx::query_scalar(
///             "DELETE FROM notes WHERE owner_id = $1 AND id = $2 AND version = $3 RETURNING id",
///         )
///         .bind(action.owner_id)
///         .bind(note_id)
///         .bind(version)
///         .fetch_optional(&mut **transaction)
///         .await
///         .map_err(PendingActionStoreError::new)?;
///         Ok(deleted.map_or(ActionRun::Outdated, ActionRun::Done))
///     }
///
///     async fn record_in(
///         &self,
///         _connection: &mut PgConnection,
///         _caller: &Caller,
///         _action: &PendingAction,
///         _note_id: &Uuid,
///         _at: Timestamp,
///     ) -> Result<(), PendingActionStoreError> {
///         // Write the activity entry of the deleted note here, with `caller.via()`, the id of the
///         // action and that the user approved it.
///         Ok(())
///     }
///
///     async fn record_rejection_in(
///         &self,
///         _connection: &mut PgConnection,
///         _action: &PendingAction,
///         _at: Timestamp,
///     ) -> Result<(), PendingActionStoreError> {
///         // Write that the user rejected the action, with its id, `via` and `kind`.
///         Ok(())
///     }
/// }
///
/// fn store(pool: PgPool) -> PostgresPendingActionStore<Notes> {
///     PostgresPendingActionStore::new(pool, Notes)
/// }
/// ```
#[derive(Clone, Debug)]
pub struct PostgresPendingActionStore<R, C = SystemClock> {
    pool: PgPool,
    runner: R,
    clock: C,
}

impl<R> PostgresPendingActionStore<R> {
    /// Creates a store on `pool` that runs approved actions with `runner`.
    #[must_use]
    pub const fn new(pool: PgPool, runner: R) -> Self {
        Self {
            pool,
            runner,
            clock: SystemClock,
        }
    }
}

impl<R, C> PostgresPendingActionStore<R, C> {
    /// Reads the current time from `clock`.
    #[must_use]
    pub fn with_clock<D: Clock>(self, clock: D) -> PostgresPendingActionStore<R, D> {
        PostgresPendingActionStore {
            pool: self.pool,
            runner: self.runner,
            clock,
        }
    }
}

/// How an approval ended before its commit.
enum Refused {
    /// The credential that asked is gone, so nobody can approve the action any more.
    DeadCredential,
    Other(PendingActionError),
}

impl<E: Into<PendingActionError>> From<E> for Refused {
    fn from(error: E) -> Self {
        Self::Other(error.into())
    }
}

impl From<sqlx::Error> for PendingActionError {
    fn from(error: sqlx::Error) -> Self {
        Self::Storage(PendingActionStoreError::new(error))
    }
}

impl From<RecheckError> for Refused {
    fn from(error: RecheckError) -> Self {
        match error {
            RecheckError::InactiveToken => Self::DeadCredential,
            RecheckError::GrantRequired(denial) if denial.missing().is_empty() => {
                Self::DeadCredential
            }
            RecheckError::GrantRequired(_)
            | RecheckError::PermissionDenied
            | RecheckError::MustAskFirst(_)
            | RecheckError::SelectionUnsupported(_)
            | RecheckError::OutsideSelection => Self::Other(PendingActionError::PermissionDenied),
            RecheckError::LimitReached(denial) => {
                Self::Other(PendingActionError::LimitReached(denial))
            }
            error @ (RecheckError::OperationReused | RecheckError::Database(_)) => {
                PendingActionStoreError::new(error).into()
            }
        }
    }
}

/// An outdated action touched nothing, so the chosen objects of its credential say nothing about it.
fn refusal_of_outdated(held: Result<Option<Held>, RecheckError>) -> Refused {
    match held {
        Ok(_) | Err(RecheckError::SelectionUnsupported(_) | RecheckError::OutsideSelection) => {
            PendingActionError::Outdated.into()
        }
        Err(ended) => ended.into(),
    }
}

impl<R: ActionRunner, C: Clock> PostgresPendingActionStore<R, C> {
    async fn run(
        &self,
        transaction: &mut Transaction<'static, Postgres>,
        approver: &Caller,
        owner_id: Uuid,
        action_id: Uuid,
    ) -> Result<(PendingAction, R::Done), Refused> {
        let action = lock_action(transaction, owner_id, action_id)
            .await?
            .ok_or(PendingActionError::NotFound)?;
        let now = self.clock.now();
        action.check_open_at(now)?;
        if !action
            .permissions
            .iter()
            .all(|needed| approver.may_use(needed))
        {
            return Err(PendingActionError::PermissionDenied.into());
        }
        let done = decide(
            transaction,
            owner_id,
            action_id,
            PendingActionState::Done,
            now,
        )
        .await?
        .ok_or(PendingActionError::NotFound)?;
        let caller = Caller::approved(action.via, &action.permissions, approver);
        lend_transaction(transaction).await?;
        let run = self.runner.run_in(transaction, &caller, &action).await?;
        take_back(transaction, "ActionRunner::run_in").await?;
        let needed: Vec<_> = action.permissions.iter().map(String::as_str).collect();
        let work = Work {
            needed: &needed,
            touched: &[],
            approval: Approval::Given,
        };
        let result = match run {
            ActionRun::Done(result) => result,
            ActionRun::Outdated => {
                let held = hold(transaction, owner_id, action.via, work, &self.clock).await;
                return Err(refusal_of_outdated(held));
            }
            ActionRun::Refused(error) => return Err(error.into()),
        };
        let touched = self.runner.touched(&action, &result);
        let touched: Vec<_> = touched
            .iter()
            .map(|(permission, objects)| Touches::new(*permission, objects))
            .collect();
        let work = Work {
            touched: &touched,
            ..work
        };
        recheck_work(transaction, owner_id, action.via, work, &self.clock).await?;
        lend_transaction(transaction).await?;
        self.runner
            .record_in(transaction, &caller, &action, &result, now)
            .await?;
        take_back(transaction, "ActionRunner::record_in").await?;
        Ok((done, result))
    }

    /// Closes the action of a dead credential, after the approval rolled back.
    async fn cancel(
        &self,
        owner_id: Uuid,
        action_id: Uuid,
    ) -> Result<PendingActionError, PendingActionError> {
        let mut connection = self.pool.acquire().await?;
        let cancelled = decide(
            &mut connection,
            owner_id,
            action_id,
            PendingActionState::Cancelled,
            self.clock.now(),
        )
        .await?;
        if cancelled.is_some() {
            return Ok(PendingActionError::Decided(PendingActionState::Cancelled));
        }
        let stored = find_action(&mut connection, owner_id, action_id).await?;
        Ok(stored.map_or(PendingActionError::NotFound, |action| {
            PendingActionError::Decided(action.state)
        }))
    }
}

impl<R: ActionRunner, C: Clock> PendingActionStore for PostgresPendingActionStore<R, C> {
    async fn ask(&self, action: NewPendingAction) -> Result<PendingAction, PendingActionError> {
        let mut transaction = self.runner.begin(&self.pool).await?;
        lock_credential(&mut transaction, action.via()).await?;
        let now = self.clock.now();
        close_expired(&mut transaction, &action, now).await?;
        let known = same_question(&mut transaction, &action).await?;
        let stored = if let Some(stored) = known {
            stored
        } else {
            if was_rejected(&mut transaction, &action, now).await? {
                return Err(PendingActionError::Rejected);
            }
            close_older(&mut transaction, &action, now).await?;
            if is_full(&mut transaction, &action).await? {
                return Err(PendingActionError::TooMany);
            }
            insert(&mut transaction, action, now).await?
        };
        transaction.commit().await?;
        Ok(stored)
    }

    async fn list_for_owner(
        &self,
        reader: &Caller,
        owner_id: Uuid,
    ) -> Result<Vec<PendingAction>, PendingActionError> {
        require_session(reader)?;
        let now = self.clock.now();
        let mut connection = self.pool.acquire().await?;
        let alive = alive_credentials(&mut connection, owner_id, now).await?;
        listed_actions(&mut connection, owner_id, &alive, now).await
    }

    async fn export_for_owner(
        &self,
        owner_id: Uuid,
    ) -> Result<Vec<PendingAction>, PendingActionError> {
        let rows = sqlx::query(concat!(
            "SELECT ",
            action_columns!(),
            " FROM pending_actions WHERE owner_id = $1 ORDER BY created_at, id"
        ))
        .bind(owner_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.iter().map(pending_action).collect::<Result<_, _>>()?)
    }

    async fn approve(
        &self,
        approver: &Caller,
        owner_id: Uuid,
        action_id: Uuid,
    ) -> Result<PendingAction, PendingActionError> {
        require_session(approver)?;
        let mut transaction = self.runner.begin(&self.pool).await?;
        let ran = self
            .run(&mut transaction, approver, owner_id, action_id)
            .await;
        match ran {
            Ok((done, result)) => {
                self.runner.commit(transaction, result).await?;
                Ok(done)
            }
            Err(Refused::Other(error)) => Err(error),
            Err(Refused::DeadCredential) => {
                transaction.rollback().await?;
                Err(self.cancel(owner_id, action_id).await?)
            }
        }
    }

    async fn reject(
        &self,
        decider: &Caller,
        owner_id: Uuid,
        action_id: Uuid,
    ) -> Result<PendingAction, PendingActionError> {
        require_session(decider)?;
        let mut transaction = self.runner.begin(&self.pool).await?;
        let action = lock_action(&mut transaction, owner_id, action_id)
            .await?
            .ok_or(PendingActionError::NotFound)?;
        let now = self.clock.now();
        action.check_open_at(now)?;
        let rejected = decide(
            &mut transaction,
            owner_id,
            action_id,
            PendingActionState::Rejected,
            now,
        )
        .await?
        .ok_or(PendingActionError::NotFound)?;
        lend_transaction(&mut transaction).await?;
        self.runner
            .record_rejection_in(&mut transaction, &rejected, now)
            .await?;
        take_back(&mut transaction, "ActionRunner::record_rejection_in").await?;
        transaction.commit().await?;
        Ok(rejected)
    }
}

/// Agents never see or answer the questions, also when a route has the wrong access rule.
fn require_session(caller: &Caller) -> Result<(), PendingActionError> {
    if caller.is_session() {
        Ok(())
    } else {
        Err(PendingActionError::PermissionDenied)
    }
}

async fn take_back(
    connection: &mut PgConnection,
    hook: &'static str,
) -> Result<(), PendingActionError> {
    take_back_transaction(connection)
        .await
        .inspect_err(|error| {
            tracing::warn!(
                hook,
                error = database_error_without_values(error),
                "a hook left a transaction that cannot commit"
            );
        })?;
    Ok(())
}

async fn lock_action(
    connection: &mut PgConnection,
    owner_id: Uuid,
    action_id: Uuid,
) -> Result<Option<PendingAction>, sqlx::Error> {
    let row = sqlx::query(concat!(
        "SELECT ",
        action_columns!(),
        " FROM pending_actions WHERE owner_id = $1 AND id = $2 FOR UPDATE"
    ))
    .bind(owner_id)
    .bind(action_id)
    .fetch_optional(connection)
    .await?;
    row.as_ref().map(pending_action).transpose()
}

async fn find_action(
    connection: &mut PgConnection,
    owner_id: Uuid,
    action_id: Uuid,
) -> Result<Option<PendingAction>, sqlx::Error> {
    let row = sqlx::query(concat!(
        "SELECT ",
        action_columns!(),
        " FROM pending_actions WHERE owner_id = $1 AND id = $2"
    ))
    .bind(owner_id)
    .bind(action_id)
    .fetch_optional(connection)
    .await?;
    row.as_ref().map(pending_action).transpose()
}

/// Decides an action that is still pending, and removes its payload.
async fn decide(
    connection: &mut PgConnection,
    owner_id: Uuid,
    action_id: Uuid,
    state: PendingActionState,
    now: Timestamp,
) -> Result<Option<PendingAction>, sqlx::Error> {
    let row = sqlx::query(concat!(
        "UPDATE pending_actions SET state = $3, decided_at = $4, payload = NULL
         WHERE owner_id = $1 AND id = $2 AND state = 'pending' RETURNING ",
        action_columns!()
    ))
    .bind(owner_id)
    .bind(action_id)
    .bind(state.as_str())
    .bind(now.to_sqlx())
    .fetch_optional(connection)
    .await?;
    row.as_ref().map(pending_action).transpose()
}

/// Orders the questions of one credential, so that their count holds.
async fn lock_credential(connection: &mut PgConnection, via: Via) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1 || $2::text, 0))")
        .bind(CREDENTIAL_LOCK_NAMESPACE)
        .bind(credential_of(via).map(|(_, id)| id))
        .execute(connection)
        .await?;
    Ok(())
}

async fn close_expired(
    connection: &mut PgConnection,
    action: &NewPendingAction,
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE pending_actions SET state = 'cancelled', decided_at = $3, payload = NULL
         WHERE owner_id = $1 AND credential_id = $2 AND state = 'pending' AND expires_at <= $3",
    )
    .bind(action.owner_id())
    .bind(credential_of(action.via()).map(|(_, id)| id))
    .bind(now.to_sqlx())
    .execute(connection)
    .await?;
    Ok(())
}

async fn same_question(
    connection: &mut PgConnection,
    action: &NewPendingAction,
) -> Result<Option<PendingAction>, sqlx::Error> {
    let row = sqlx::query(concat!(
        "SELECT ",
        action_columns!(),
        " FROM pending_actions
         WHERE owner_id = $1 AND credential_id = $2 AND payload_hash = $3 AND state = 'pending'"
    ))
    .bind(action.owner_id())
    .bind(credential_of(action.via()).map(|(_, id)| id))
    .bind(&action.payload_hash()[..])
    .fetch_optional(connection)
    .await?;
    row.as_ref().map(pending_action).transpose()
}

/// Whether the user rejected the same question, whatever the agent asked in between.
async fn was_rejected(
    connection: &mut PgConnection,
    action: &NewPendingAction,
    now: Timestamp,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM pending_actions
             WHERE owner_id = $1 AND credential_id = $2 AND payload_hash = $3
               AND state = 'rejected' AND decided_at > $4
         )",
    )
    .bind(action.owner_id())
    .bind(credential_of(action.via()).map(|(_, id)| id))
    .bind(&action.payload_hash()[..])
    .bind((now - REJECTED_QUESTION_PAUSE).to_sqlx())
    .fetch_one(connection)
    .await
}

/// Cancels the open question about the same object, which the new one replaces.
async fn close_older(
    connection: &mut PgConnection,
    action: &NewPendingAction,
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    let Some(object_hash) = action.object_hash() else {
        return Ok(());
    };
    sqlx::query(
        "UPDATE pending_actions SET state = 'cancelled', decided_at = $4, payload = NULL
         WHERE owner_id = $1 AND credential_id = $2 AND object_hash = $3 AND state = 'pending'",
    )
    .bind(action.owner_id())
    .bind(credential_of(action.via()).map(|(_, id)| id))
    .bind(&object_hash[..])
    .bind(now.to_sqlx())
    .execute(connection)
    .await?;
    Ok(())
}

async fn is_full(
    connection: &mut PgConnection,
    action: &NewPendingAction,
) -> Result<bool, PendingActionError> {
    let open: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pending_actions
         WHERE owner_id = $1 AND credential_id = $2 AND state = 'pending'",
    )
    .bind(action.owner_id())
    .bind(credential_of(action.via()).map(|(_, id)| id))
    .fetch_one(connection)
    .await?;
    let maximum = i64::try_from(MAX_OPEN_PENDING_ACTIONS).map_err(PendingActionStoreError::new)?;
    Ok(open >= maximum)
}

async fn insert(
    connection: &mut PgConnection,
    action: NewPendingAction,
    now: Timestamp,
) -> Result<PendingAction, sqlx::Error> {
    let payload_hash = *action.payload_hash();
    let object_hash = action.object_hash().copied();
    let action = action.into_action(Uuid::now_v7(), now);
    let (via_kind, credential_id) = credential_of(action.via).unzip();
    let row = sqlx::query(concat!(
        "INSERT INTO pending_actions
             (id, owner_id, via_kind, credential_id, kind, permissions, payload, payload_hash,
              object_hash, created_at, expires_at, state)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 'pending')
         RETURNING ",
        action_columns!()
    ))
    .bind(action.id)
    .bind(action.owner_id)
    .bind(via_kind)
    .bind(credential_id)
    .bind(&action.kind)
    .bind(action.permissions.iter().collect::<Vec<_>>())
    .bind(&action.payload)
    .bind(&payload_hash[..])
    .bind(object_hash.as_ref().map(|hash| &hash[..]))
    .bind(action.created_at.to_sqlx())
    .bind(action.expires_at.to_sqlx())
    .fetch_one(connection)
    .await?;
    pending_action(&row)
}

/// The open questions of `alive` credentials and the decided ones. The filter comes before the limit, so
/// the questions of a revoked credential push out nothing.
async fn listed_actions(
    connection: &mut PgConnection,
    owner_id: Uuid,
    alive: &[Uuid],
    now: Timestamp,
) -> Result<Vec<PendingAction>, PendingActionError> {
    let limit = i64::try_from(MAX_LISTED_PENDING_ACTIONS).map_err(PendingActionStoreError::new)?;
    let rows = sqlx::query(concat!(
        "SELECT ",
        action_columns!(),
        " FROM pending_actions
         WHERE owner_id = $1
           AND (state <> 'pending' OR (expires_at > $2 AND credential_id = ANY($3)))
         ORDER BY (state = 'pending') DESC, created_at DESC, id DESC
         LIMIT $4"
    ))
    .bind(owner_id)
    .bind(now.to_sqlx())
    .bind(alive)
    .bind(limit)
    .fetch_all(connection)
    .await?;
    Ok(rows.iter().map(pending_action).collect::<Result<_, _>>()?)
}

/// The credentials with an open question that still work. It reads only a table that such a question
/// names, because a product may not have the other one.
async fn alive_credentials(
    connection: &mut PgConnection,
    owner_id: Uuid,
    now: Timestamp,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let mut alive = Vec::new();
    for (via_kind, statement) in [
        (
            OAUTH_CLIENT,
            "SELECT id FROM client_grants
             WHERE owner_id = $1 AND id = ANY($2) AND expires_at > $3
               AND revoked_at IS NULL AND replaced_at IS NULL",
        ),
        (
            API_TOKEN,
            "SELECT id FROM api_tokens
             WHERE owner_id = $1 AND id = ANY($2) AND (expires_at IS NULL OR expires_at > $3)
               AND revoked_at IS NULL",
        ),
    ] {
        let asking: Vec<Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT credential_id FROM pending_actions
             WHERE owner_id = $1 AND via_kind = $2 AND state = 'pending' AND expires_at > $3",
        )
        .bind(owner_id)
        .bind(via_kind)
        .bind(now.to_sqlx())
        .fetch_all(&mut *connection)
        .await?;
        if asking.is_empty() {
            continue;
        }
        let found: Vec<Uuid> = sqlx::query_scalar(statement)
            .bind(owner_id)
            .bind(asking)
            .bind(now.to_sqlx())
            .fetch_all(&mut *connection)
            .await?;
        alive.extend(found);
    }
    Ok(alive)
}

const fn credential_of(via: Via) -> Option<(&'static str, Uuid)> {
    match via {
        Via::OauthClient(id) => Some((OAUTH_CLIENT, id)),
        Via::ApiToken(id) => Some((API_TOKEN, id)),
        Via::Session | Via::System => None,
    }
}

fn via_from_sql(row: &PgRow) -> Result<Via, sqlx::Error> {
    let id = row.try_get("credential_id")?;
    match row.try_get("via_kind")? {
        OAUTH_CLIENT => Ok(Via::OauthClient(id)),
        API_TOKEN => Ok(Via::ApiToken(id)),
        _ => Err(sqlx::Error::Decode("unknown kind of credential".into())),
    }
}

fn pending_action(row: &PgRow) -> Result<PendingAction, sqlx::Error> {
    let permissions: Vec<String> = row.try_get("permissions")?;
    let state = PendingActionState::parse(row.try_get("state")?)
        .ok_or_else(|| sqlx::Error::Decode("unknown state of a pending action".into()))?;
    let refused_at: Option<SqlTimestamp> = row.try_get("refused_at")?;
    let refusal: Option<String> = row.try_get("refusal")?;
    Ok(PendingAction {
        id: row.try_get("id")?,
        owner_id: row.try_get("owner_id")?,
        via: via_from_sql(row)?,
        kind: row.try_get("kind")?,
        permissions: permissions.into_iter().collect(),
        payload: row.try_get::<Option<Value>, _>("payload")?,
        created_at: row.try_get::<SqlTimestamp, _>("created_at")?.to_jiff(),
        expires_at: row.try_get::<SqlTimestamp, _>("expires_at")?.to_jiff(),
        decided_at: row
            .try_get::<Option<SqlTimestamp>, _>("decided_at")?
            .map(SqlTimestamp::to_jiff),
        state,
        refused_send: refused_at.zip(refusal).map(|(at, code)| RefusedSend {
            at: at.to_jiff(),
            code,
        }),
    })
}
