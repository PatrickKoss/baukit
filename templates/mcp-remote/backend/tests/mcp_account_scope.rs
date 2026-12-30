//! A tool that writes, in the scope that the MCP router gives every call.

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use baukit_audit::{AuditAction, TransactionalAuditEvents as _};
use baukit_auth::{Principal as Identity, access::Caller};
use baukit_erasure::begin_fenced_write;
use baukit_mcp::{CancellationToken, Principal, ScopedTool, ToolError, ToolService};
use jiff::Timestamp;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::sync::Notify;
use uuid::Uuid;

use crate::support::world::{OWNER, TestResult, World};

use {{ context.app_crate }}_api::AccountScopes;
use {{ context.app_crate }}_bin::audit_events;
use {{ context.app_crate }}_mcp::AccountTools;
use {{ context.app_crate }}_postgres::PostgresUserRepository;

/// Writes an item and records an audit entry. A call with `slow` waits for `resume` first.
struct WriteTool {
    pool: PgPool,
    started: Arc<Notify>,
    resume: Arc<Notify>,
}

impl WriteTool {
    async fn write(&self, subject: &str) -> TestResult {
        let mut transaction = begin_fenced_write(&self.pool).await?;
        let owner = Uuid::new_v4();
        sqlx::query("INSERT INTO sync_revisions (owner_id, last_revision) VALUES ($1, 1)")
            .bind(owner)
            .execute(&mut *transaction)
            .await?;
        sqlx::query("INSERT INTO items (owner_id, id, name, revision) VALUES ($1, $2, 'tool', 1)")
            .bind(owner)
            .bind(Uuid::now_v7())
            .execute(&mut *transaction)
            .await?;
        let action = AuditAction::OwnDataExported {
            account: subject,
            request_id: Uuid::now_v7(),
        };
        audit_events(self.pool.clone())?
            .record_in(&mut transaction, action, Timestamp::now())
            .await?;
        transaction.commit().await?;
        Ok(())
    }
}

impl ToolService for WriteTool {
    fn tools(&self) -> Vec<ScopedTool> {
        Vec::new()
    }

    async fn call(
        &self,
        principal: &Principal,
        _name: &str,
        arguments: Value,
        _cancellation: CancellationToken,
    ) -> Result<Value, ToolError> {
        self.started.notify_one();
        if arguments.get("slow") == Some(&Value::Bool(true)) {
            self.resume.notified().await;
        }
        let written = self.write(principal.subject()).await;
        written.map_err(|error| ToolError::new("not_written", error.to_string()))?;
        Ok(json!({}))
    }
}

const HELD_BYTES: usize = 128 * 1024;

/// Keeps a large local across an await, as a tool with transactions and nested scopes does.
struct LargeTool;

impl ToolService for LargeTool {
    fn tools(&self) -> Vec<ScopedTool> {
        Vec::new()
    }

    async fn call(
        &self,
        _principal: &Principal,
        _name: &str,
        _arguments: Value,
        _cancellation: CancellationToken,
    ) -> Result<Value, ToolError> {
        let held = [1_u8; HELD_BYTES];
        tokio::task::yield_now().await;
        let sum: usize = held.iter().copied().map(usize::from).sum();
        Ok(json!({ "held": sum }))
    }
}

fn person() -> Principal {
    let identity = Identity::new(OWNER).with_session();
    Principal::from(identity.clone()).with_caller(Caller::from_principal(&identity))
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_tool_that_writes_during_an_erasure_stores_nothing() -> TestResult {
    let world = World::start().await?;
    let store = world.fixture.erasure.service.store().clone();
    let users = PostgresUserRepository::new(world.pool.clone(), store.clone());
    let (started, resume) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let tool = WriteTool {
        pool: world.pool.clone(),
        started: Arc::clone(&started),
        resume: Arc::clone(&resume),
    };
    let tools = Arc::new(AccountTools::new(
        tool,
        AccountScopes::new(Arc::new(users), store),
    ));
    let call = |slow: bool| {
        let tools = Arc::clone(&tools);
        async move {
            let arguments = json!({ "slow": slow });
            let written = tools
                .call(&person(), "write", arguments, CancellationToken::new())
                .await;
            written.map_err(|error| error.code)
        }
    };

    assert_eq!(call(false).await, Ok(json!({})));
    started.notified().await;
    assert_eq!(world.count("items").await?, 1);
    assert_eq!(world.count("baukit_activity_entries").await?, 1);
    sqlx::query("DELETE FROM items")
        .execute(&world.pool)
        .await?;

    let late = tokio::spawn(call(true));
    started.notified().await;
    let erased = world
        .send(&world.session(OWNER)?, Method::DELETE, "/me", Value::Null)
        .await?;
    assert!(erased.status.is_success(), "{}", erased.body);
    resume.notify_one();
    assert_eq!(late.await?, Err("not_written".to_owned()));
    assert_eq!(world.count("items").await?, 0);
    assert_eq!(world.count("baukit_activity_feeds").await?, 0);

    assert_eq!(call(false).await, Err("profile_erased".to_owned()));
    let export = world.get(&world.session(OWNER)?, "/me/export").await?;
    assert_ne!(export.status, StatusCode::OK, "the routes refuse the same");
    assert_eq!(world.count("user_identities").await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_tool_that_holds_much_does_not_grow_the_stack_of_its_callers() -> TestResult {
    let world = World::start().await?;
    let store = world.fixture.erasure.service.store().clone();
    let users = PostgresUserRepository::new(world.pool.clone(), store.clone());
    let tools = AccountTools::new(LargeTool, AccountScopes::new(Arc::new(users), store));
    let person = person();

    let call = tools.call(&person, "large", json!({}), CancellationToken::new());
    let size = std::mem::size_of_val(&call);
    assert!(size < HELD_BYTES, "the call holds {size} bytes");
    let answer = call.await.map_err(|error| error.code)?;
    assert_eq!(answer, json!({ "held": HELD_BYTES }));
    Ok(())
}
