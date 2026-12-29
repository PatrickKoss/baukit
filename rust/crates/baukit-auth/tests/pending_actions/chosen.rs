//! Approvals of an agent whose chosen notebooks change while its action waits.

use baukit_auth::{
    access::{Caller, Permission, Touches},
    pending_action::{
        ActionRun, ActionRunner, PendingActionStoreError, PostgresPendingActionStore,
        recheck_approved_send,
    },
};
use jiff::Timestamp;
use sqlx::{PgConnection, Postgres, Transaction};

use super::*;
use crate::{credential_recheck::delete_notes, pending_notes::DeleteNote};

const NOTES_DELETE_IN: Permission = Permission::new("notes:delete").within("notebook").askable();

/// Deletes a note of one notebook.
#[derive(Clone, Copy)]
struct DeleteFrom(Uuid);

impl ActionRunner for DeleteFrom {
    type Done = Uuid;

    async fn begin(
        &self,
        pool: &PgPool,
    ) -> Result<Transaction<'static, Postgres>, PendingActionStoreError> {
        DeleteNote.begin(pool).await
    }

    async fn run_in(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        caller: &Caller,
        action: &PendingAction,
    ) -> Result<ActionRun<Uuid>, PendingActionStoreError> {
        DeleteNote.run_in(transaction, caller, action).await
    }

    fn touched(&self, _action: &PendingAction, _done: &Uuid) -> Vec<(Permission, Vec<Uuid>)> {
        vec![(NOTES_DELETE_IN, vec![self.0])]
    }

    async fn record_in(
        &self,
        connection: &mut PgConnection,
        caller: &Caller,
        action: &PendingAction,
        note_id: &Uuid,
        at: Timestamp,
    ) -> Result<(), PendingActionStoreError> {
        DeleteNote
            .record_in(connection, caller, action, note_id, at)
            .await
    }

    async fn record_rejection_in(
        &self,
        connection: &mut PgConnection,
        action: &PendingAction,
        at: Timestamp,
    ) -> Result<(), PendingActionStoreError> {
        DeleteNote.record_rejection_in(connection, action, at).await
    }
}

async fn choose(pool: &PgPool, action: &PendingAction, notebook: Uuid) -> Result<(), TestError> {
    let changed = sqlx::query("UPDATE client_grants SET resources = $2 WHERE id = $1")
        .bind(credential_id(action.via))
        .bind(serde_json::json!({ "notebook": [notebook] }))
        .execute(pool)
        .await?;
    assert_eq!(changed.rows_affected(), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_approval_and_its_send_follow_the_choice_of_that_moment() -> Result<(), TestError> {
    let (_container, product) = product().await?;
    let owner_id = owner(&product.pool).await?;
    let caller = product.asking_assistant(owner_id).await?;
    let (_, action) = product.ask_to_delete(owner_id, &caller).await?;
    let (diary, work) = (Uuid::now_v7(), Uuid::now_v7());
    let actions = PostgresPendingActionStore::new(product.pool.clone(), DeleteFrom(diary))
        .with_clock(product.clock.clone());

    choose(&product.pool, &action, work).await?;
    let outside = actions.approve(&session(), owner_id, action.id).await;
    assert!(matches!(outside, Err(PendingActionError::PermissionDenied)));
    choose(&product.pool, &action, diary).await?;
    let unnamed = product
        .actions
        .approve(&session(), owner_id, action.id)
        .await;
    assert!(matches!(unnamed, Err(PendingActionError::PermissionDenied)));
    assert_eq!(note_count(&product.pool, owner_id).await?, 1);
    let (state, _) = stored_state(&product.pool, action.id).await?;
    assert_eq!(state, "pending");

    let done = actions.approve(&session(), owner_id, action.id).await?;
    assert_eq!(done.state, PendingActionState::Done);
    assert_eq!(note_count(&product.pool, owner_id).await?, 0);

    let claim = claim_approved_send(&product.pool, owner_id, action.id, &product.clock)
        .await?
        .ok_or("the first claim")?;
    let mut connection = product.pool.acquire().await?;
    let containers = [diary];
    let touched = [Touches::new(NOTES_DELETE_IN, &containers)];
    recheck_approved_send(&mut connection, &claim, &touched, &product.clock).await?;
    choose(&product.pool, &action, work).await?;
    let refused = recheck_approved_send(&mut connection, &claim, &touched, &product.clock).await;
    assert!(matches!(refused, Err(RecheckError::OutsideSelection)));

    let (_, outdated) = product.ask_to_delete(owner_id, &caller).await?;
    delete_notes(&mut connection, owner_id).await?;
    let gone = actions.approve(&session(), owner_id, outdated.id).await;
    assert!(matches!(gone, Err(PendingActionError::Outdated)));
    Ok(())
}
