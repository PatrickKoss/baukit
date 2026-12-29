//! The job of an approved send and the reservation of an approved spend.

use baukit_auth::{
    access::Caller,
    credential_usage::{Spend, SpendHold},
    pending_action::{
        ActionRun, ActionRunner, NewPendingAction, PendingActionStoreError,
        PostgresPendingActionStore, SendClaim, recheck_approved_send, record_refused_send,
    },
};
use jiff::Timestamp;
use serde_json::json;
use sqlx::{PgConnection, Postgres, Transaction};

use super::*;
use crate::pending_notes::{DeleteNote, MovedClock};

impl Product {
    async fn approved(&self, owner_id: Uuid) -> Result<PendingAction, TestError> {
        let caller = self.asking_assistant(owner_id).await?;
        let (_, action) = self.ask_to_delete(owner_id, &caller).await?;
        Ok(self
            .actions
            .approve(&session(), owner_id, action.id)
            .await?)
    }

    async fn claim(&self, action: &PendingAction) -> Result<Option<SendClaim>, sqlx::Error> {
        claim_approved_send(&self.pool, action.owner_id, action.id, &self.clock).await
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_job_of_an_approved_send_checks_the_credential_again() -> Result<(), TestError> {
    let (_container, product) = product().await?;
    let owner_id = owner(&product.pool).await?;
    let caller = product.asking_assistant(owner_id).await?;
    let (_, waiting) = product.ask_to_delete(owner_id, &caller).await?;
    assert_eq!(product.claim(&waiting).await?, None);

    let action = product.approved(owner_id).await?;
    let claim = product.claim(&action).await?.ok_or("the first claim")?;
    let check = async |claim: &SendClaim| {
        let mut transaction = product.pool.begin().await?;
        recheck_approved_send(&mut transaction, claim, &[], &product.clock).await
    };
    assert_eq!(check(&claim).await?, action.via);
    assert_eq!(product.writes(owner_id).await?, 1);

    product.end(owner_id, action.via).await?;
    let refusal = check(&claim)
        .await
        .err()
        .ok_or("a dead grant sends nothing")?;
    let code = refusal.refusal_code().ok_or("a final refusal")?;
    assert_eq!(code, "grant_required");
    assert!(record_refused_send(&product.pool, claim, code, &product.clock).await?);
    let listed = product.actions.list_for_owner(&session(), owner_id).await?;
    let shown = listed.iter().find(|listed| listed.id == action.id);
    let shown = shown.ok_or("the action")?;
    assert_eq!(shown.state, PendingActionState::Done);
    let refused = shown.refused_send.as_ref().ok_or("not sent")?;
    assert_eq!(refused.code, "grant_required");
    assert_eq!(refused.at, product.clock.now());
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_retry_after_a_crash_cannot_claim_the_send_again() -> Result<(), TestError> {
    let (_container, product) = product().await?;
    let owner_id = owner(&product.pool).await?;
    let action = product.approved(owner_id).await?;
    let repeat = async || {
        let mut transaction = product.pool.begin().await?;
        repeat_approved_send(&mut transaction, owner_id, action.id, &[], &product.clock).await
    };
    let unclaimed = repeat().await;
    assert!(matches!(unclaimed, Err(RecheckError::PermissionDenied)));

    let (first, second) = tokio::join!(product.claim(&action), product.claim(&action));
    let claims: Vec<_> = [first?, second?].into_iter().flatten().collect();
    assert_eq!(claims.len(), 1);
    drop(claims);
    assert_eq!(product.claim(&action).await?, None);
    assert_eq!(repeat().await?, action.via);
    product.end(owner_id, action.via).await?;
    let refused = repeat().await;
    assert!(matches!(refused, Err(RecheckError::GrantRequired(_))));
    Ok(())
}

/// Buys as many credits as the payload says.
#[derive(Clone)]
struct BuyCredits(MovedClock);

impl ActionRunner for BuyCredits {
    type Done = SpendHold;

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
    ) -> Result<ActionRun<SpendHold>, PendingActionStoreError> {
        let payload = action.payload.as_ref();
        let units = payload.and_then(|payload| payload.get("units")?.as_u64());
        let spend = Spend {
            operation_id: action.id,
            units: units.and_then(|units| units.try_into().ok()).unwrap_or(0),
        };
        let needed = [NOTES_DELETE];
        let held = caller
            .reserve_spend(&mut *transaction, action.owner_id, &needed, spend, &self.0)
            .await;
        Ok(held.map_or_else(ActionRun::Refused, ActionRun::Done))
    }

    async fn record_in(
        &self,
        _connection: &mut PgConnection,
        _caller: &Caller,
        _action: &PendingAction,
        _done: &SpendHold,
        _at: Timestamp,
    ) -> Result<(), PendingActionStoreError> {
        Ok(())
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

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_approved_spend_counts_once_and_stays_inside_the_daily_limit() -> Result<(), TestError> {
    let (_container, product) = product().await?;
    let owner_id = owner(&product.pool).await?;
    let caller = product.asking_assistant(owner_id).await?;
    let grant_id = credential_id(caller.via().ok_or("a grant")?);
    let limited = ClientGrantChange {
        spend_limit_per_day: LimitChange::Set(NonZeroU32::new(5).ok_or("a limit")?),
        resources: baukit_auth::chosen_objects::ResourcesChange::keep(),
        ..product.change(&[NOTES_READ, NOTES_DELETE], AskFirstChange::keep())
    };
    product.grants.change(owner_id, grant_id, limited).await?;
    let actions =
        PostgresPendingActionStore::new(product.pool.clone(), BuyCredits(product.clock.clone()))
            .with_clock(product.clock.clone());
    let ask = async |units: u32| {
        let payload = json!({ "units": units });
        let question =
            NewPendingAction::new(owner_id, &caller, "credits.buy", &[NOTES_DELETE], payload)?;
        Ok::<_, TestError>(actions.ask(question).await?)
    };
    let used = async || {
        sqlx::query_as::<_, (i64, i64)>(
            "SELECT coalesce(sum(writes), 0)::bigint, coalesce(sum(spent), 0)::bigint
             FROM credential_usage WHERE owner_id = $1",
        )
        .bind(owner_id)
        .fetch_one(&product.pool)
        .await
    };

    let bought = ask(3).await?;
    actions.approve(&session(), owner_id, bought.id).await?;
    let again = actions.approve(&session(), owner_id, bought.id).await;
    assert_eq!(decided(again), PendingActionState::Done);
    assert_eq!(used().await?, (1, 3));

    let expensive = ask(4).await?;
    let refused = actions.approve(&session(), owner_id, expensive.id).await;
    assert!(matches!(refused, Err(PendingActionError::LimitReached(_))));
    assert_eq!(used().await?, (1, 3));
    let listed = actions.list_for_owner(&session(), owner_id).await?;
    assert_eq!(listed[0], expensive);

    let free = ask(0).await?;
    actions.approve(&session(), owner_id, free.id).await?;
    assert_eq!(used().await?, (2, 3));
    Ok(())
}
