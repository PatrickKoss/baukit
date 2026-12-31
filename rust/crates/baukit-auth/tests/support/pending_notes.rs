//! Notes with a version that an agent deletes after the user approved it.

use std::{
    error::Error,
    sync::{Arc, Mutex},
    time::Instant,
};

use baukit_audit::Via;
use baukit_auth::{
    ApiTokenService, NewApiToken, PostgresApiTokenStore, Principal,
    access::{Caller, Permission},
    ask_first::AskFirstChange,
    client_grant::{ClientGrantChange, ClientGrantService, LimitChange, PostgresClientGrantStore},
    pending_action::{
        ActionRun, ActionRunner, NewPendingAction, PendingAction, PendingActionStoreError,
        PostgresPendingActionStore,
    },
};
use baukit_core::clock::Clock;
use jiff::{SignedDuration, Timestamp};
use serde_json::json;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

pub type TestError = Box<dyn Error + Send + Sync>;

pub const NOTES_READ: Permission = Permission::new("notes:read");
pub const NOTES_DELETE: Permission = Permission::new("notes:delete").askable();
pub const DELETE_NOTE: &str = "note.delete";

#[derive(Clone)]
pub struct MovedClock(Arc<Mutex<Timestamp>>);

impl MovedClock {
    pub fn at(now: Timestamp) -> Self {
        Self(Arc::new(Mutex::new(now)))
    }

    pub fn advance(&self, by: SignedDuration) {
        *self.0.lock().expect("clock") += by;
    }
}

impl Clock for MovedClock {
    fn now(&self) -> Timestamp {
        *self.0.lock().expect("clock")
    }

    fn instant(&self) -> Instant {
        Instant::now()
    }
}

/// Adds what the runner needs to the tables of the credential fixture.
pub async fn prepare(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(
        "ALTER TABLE notes ADD COLUMN version BIGINT NOT NULL DEFAULT 1;
         CREATE TABLE note_log (
             owner_id UUID NOT NULL REFERENCES owners (id) ON DELETE CASCADE,
             note_id UUID NOT NULL,
             credential_id UUID NOT NULL,
             action_id UUID NOT NULL
         );
         CREATE TABLE rejection_log (
             action_id UUID PRIMARY KEY,
             credential_id UUID NOT NULL,
             kind TEXT NOT NULL,
             has_payload BOOLEAN NOT NULL
         );",
    )
    .execute(pool)
    .await?;
    Ok(())
}

#[derive(Clone, Copy)]
pub struct DeleteNote;

pub fn note_of(action: &PendingAction) -> Option<(Uuid, i64)> {
    let payload = action.payload.as_ref()?;
    let id = payload.get("noteId")?.as_str()?.parse().ok()?;
    Some((id, payload.get("version")?.as_i64()?))
}

pub fn credential_id(via: Via) -> Uuid {
    match via {
        Via::ApiToken(id) | Via::OauthClient(id) => id,
        other => panic!("expected a credential, got {other:?}"),
    }
}

impl ActionRunner for DeleteNote {
    type Done = Uuid;

    async fn begin(
        &self,
        pool: &PgPool,
    ) -> Result<Transaction<'static, Postgres>, PendingActionStoreError> {
        pool.begin().await.map_err(PendingActionStoreError::new)
    }

    async fn run_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        caller: &Caller,
        action: &PendingAction,
    ) -> Result<ActionRun<Uuid>, PendingActionStoreError> {
        assert!(caller.may(NOTES_DELETE));
        assert!(!caller.may(NOTES_READ));
        assert!(!caller.is_session());
        let (note_id, version) = note_of(action).expect("a note");
        let deleted = sqlx::query_scalar(
            "DELETE FROM notes WHERE owner_id = $1 AND id = $2 AND version = $3 RETURNING id",
        )
        .bind(action.owner_id)
        .bind(note_id)
        .bind(version)
        .fetch_optional(&mut **transaction)
        .await
        .map_err(PendingActionStoreError::new)?;
        Ok(deleted.map_or(ActionRun::Outdated, ActionRun::Done))
    }

    async fn record_in(
        &self,
        connection: &mut PgConnection,
        caller: &Caller,
        action: &PendingAction,
        note_id: &Uuid,
        _at: Timestamp,
    ) -> Result<(), PendingActionStoreError> {
        sqlx::query(
            "INSERT INTO note_log (owner_id, note_id, credential_id, action_id)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(action.owner_id)
        .bind(note_id)
        .bind(caller.via().map(credential_id))
        .bind(action.id)
        .execute(connection)
        .await
        .map_err(PendingActionStoreError::new)?;
        Ok(())
    }

    async fn record_rejection_in(
        &self,
        connection: &mut PgConnection,
        action: &PendingAction,
        _at: Timestamp,
    ) -> Result<(), PendingActionStoreError> {
        sqlx::query(
            "INSERT INTO rejection_log (action_id, credential_id, kind, has_payload)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(action.id)
        .bind(credential_id(action.via))
        .bind(&action.kind)
        .bind(action.payload.is_some())
        .execute(connection)
        .await
        .map_err(PendingActionStoreError::new)?;
        Ok(())
    }
}

/// The user in the app.
pub fn session() -> Caller {
    Caller::from_principal(&Principal::new("alice").with_session())
}

/// The services of one product over one database and one clock.
pub struct Product {
    pub pool: PgPool,
    pub clock: MovedClock,
    pub grants: ClientGrantService<PostgresClientGrantStore, MovedClock>,
    pub tokens: ApiTokenService<PostgresApiTokenStore>,
    pub actions: PostgresPendingActionStore<DeleteNote, MovedClock>,
}

impl Product {
    pub fn new(pool: &PgPool, now: Timestamp) -> Result<Self, TestError> {
        let clock = MovedClock::at(now);
        let grants = Arc::new(PostgresClientGrantStore::new(pool.clone()));
        let tokens = Arc::new(PostgresApiTokenStore::new(pool.clone()));
        Ok(Self {
            grants: ClientGrantService::new(grants, &[NOTES_READ])?
                .with_ask_first(&[NOTES_DELETE])
                .with_clock(clock.clone()),
            tokens: ApiTokenService::new(tokens).with_ask_first(&[NOTES_DELETE]),
            actions: PostgresPendingActionStore::new(pool.clone(), DeleteNote)
                .with_clock(clock.clone()),
            pool: pool.clone(),
            clock,
        })
    }

    pub async fn assistant(&self, owner_id: Uuid) -> Result<Caller, TestError> {
        let assistant = Principal::new("alice")
            .with_client("https://id.example", "assistant")
            .with_scopes(["notes:read", "notes:delete"]);
        Ok(self.grants.caller(owner_id, &assistant).await?)
    }

    pub fn change(
        &self,
        permissions: &[Permission],
        ask_first: AskFirstChange,
    ) -> ClientGrantChange {
        ClientGrantChange {
            label: None,
            permissions: permissions
                .iter()
                .map(|permission| permission.as_str().to_owned())
                .collect(),
            ask_first,
            write_limit_per_day: LimitChange::Keep,
            spend_limit_per_day: LimitChange::Keep,
            resources: baukit_auth::chosen_objects::ResourcesChange::keep(),
            expires_at: self.clock.now() + SignedDuration::from_hours(300 * 24),
        }
    }

    /// An assistant that may delete notes and starts with "ask me first", because that is the default.
    pub async fn asking_assistant(&self, owner_id: Uuid) -> Result<Caller, TestError> {
        let id = credential_id(self.assistant(owner_id).await?.via().ok_or("a grant")?);
        let change = self.change(&[NOTES_READ, NOTES_DELETE], AskFirstChange::keep());
        self.grants.change(owner_id, id, change).await?;
        self.assistant(owner_id).await
    }

    /// An API token for which the user turned "ask me first" on.
    pub async fn asking_token(&self, owner_id: Uuid) -> Result<Caller, TestError> {
        let expires_at = self.clock.now() + SignedDuration::from_hours(300 * 24);
        let token =
            NewApiToken::new("CLI", ["notes:delete"], expires_at).with_ask_first(["notes:delete"]);
        let issued = self
            .tokens
            .issue_at(owner_id, token, self.clock.now())
            .await?;
        let principal = Principal::from_stored_api_token("alice", issued.token);
        Ok(Caller::from_principal(&principal))
    }

    pub async fn end(&self, owner_id: Uuid, via: Via) -> Result<(), TestError> {
        match via {
            Via::OauthClient(id) => self.grants.revoke(owner_id, id).await?,
            Via::ApiToken(id) => {
                let now = self.clock.now();
                self.tokens.revoke_at(owner_id, id, now).await?;
            }
            Via::Session | Via::System => return Err("only a credential ends".into()),
        }
        Ok(())
    }

    pub async fn add_note(&self, owner_id: Uuid) -> Result<Uuid, TestError> {
        let id = Uuid::now_v7();
        sqlx::query("INSERT INTO notes (id, owner_id) VALUES ($1, $2)")
            .bind(id)
            .bind(owner_id)
            .execute(&self.pool)
            .await?;
        Ok(id)
    }

    pub async fn log(&self, owner_id: Uuid) -> Result<Vec<(Uuid, Uuid)>, TestError> {
        Ok(
            sqlx::query_as("SELECT note_id, credential_id FROM note_log WHERE owner_id = $1")
                .bind(owner_id)
                .fetch_all(&self.pool)
                .await?,
        )
    }

    pub async fn writes(&self, owner_id: Uuid) -> Result<i64, TestError> {
        Ok(sqlx::query_scalar(
            "SELECT coalesce(sum(writes), 0)::bigint FROM credential_usage WHERE owner_id = $1",
        )
        .bind(owner_id)
        .fetch_one(&self.pool)
        .await?)
    }
}

pub fn question(
    owner_id: Uuid,
    caller: &Caller,
    note_id: Uuid,
    version: i64,
) -> Result<NewPendingAction, TestError> {
    let payload = json!({"noteId": note_id, "version": version});
    Ok(
        NewPendingAction::new(owner_id, caller, DELETE_NOTE, &[NOTES_DELETE], payload)?
            .about(&note_id.to_string()),
    )
}
