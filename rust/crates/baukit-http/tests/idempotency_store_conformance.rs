#![cfg(test)]
//! The shared conformance check for replay-safe mutations on [`PostgresIdempotencyReceipts`].

use std::num::NonZeroU32;

use baukit_http::{
    ClaimError, Claimed, IdempotencyError, IdempotencyReceipts, StoredAnswer,
    erase_owner_idempotency_receipts, purge_idempotency_receipts,
};
use baukit_test::{
    CommitCheckpoint, ReplayConformanceInputs, ReplayOperation, ReplayOutcome, ReplayRequest,
    ReplaySafeMutationAdapter, ReplaySnapshot, assert_replay_safe_mutation_conformance,
};
use jiff::Timestamp;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::idempotency_store::{Shop, TestError, insert_note, request};

fn operation_name(operation: ReplayOperation) -> &'static str {
    match operation {
        ReplayOperation::Primary => "create_note",
        ReplayOperation::Secondary => "archive_note",
    }
}

fn snapshot(answer: &StoredAnswer) -> Result<ReplaySnapshot, serde_json::Error> {
    Ok(ReplaySnapshot {
        status: answer.status().as_u16(),
        body: serde_json::from_slice(answer.body())?,
    })
}

impl ReplaySafeMutationAdapter for Shop {
    type Owner = Uuid;
    type Error = TestError;

    async fn create_owner(&self) -> Result<Uuid, TestError> {
        Ok(self.owner().await?)
    }

    async fn execute(
        &self,
        sent: ReplayRequest<'_, Uuid>,
        checkpoint: CommitCheckpoint,
    ) -> Result<ReplayOutcome, TestError> {
        let body: Value = serde_json::from_str(sent.body)?;
        let canonical = serde_json::to_string(&body)?;
        let operation = operation_name(sent.operation);
        let request = request(*sent.owner, operation, sent.key, &canonical);
        let mut transaction = self.pool.begin().await?;
        let claimed = self
            .receipts
            .claim(&mut transaction, &request, Timestamp::now())
            .await;
        let claim = match claimed {
            Ok(Claimed::Fresh(claim)) => claim,
            Ok(Claimed::Replay(answer)) => return Ok(ReplayOutcome::Replayed(snapshot(&answer)?)),
            Err(ClaimError::Refused(IdempotencyError::Reused)) => {
                return Ok(ReplayOutcome::Conflict);
            }
            Err(ClaimError::Refused(IdempotencyError::InProgress)) => {
                return Ok(ReplayOutcome::InProgress);
            }
            Err(error) => return Err(error.into()),
        };
        insert_note(&mut transaction, *sent.owner, operation, &canonical).await?;
        let answer = json!({ "id": Uuid::new_v4(), "note": body });
        let answer = StoredAnswer::new(
            axum::http::StatusCode::CREATED,
            serde_json::to_vec(&answer)?,
        )?;
        self.receipts
            .finish(&mut transaction, claim, &answer)
            .await?;
        checkpoint.reached().await?;
        transaction.commit().await?;
        Ok(ReplayOutcome::Applied(snapshot(&answer)?))
    }

    async fn effects(&self, owner: &Uuid) -> Result<u64, TestError> {
        Ok(u64::try_from(self.notes(*owner).await?)?)
    }

    async fn replay_records(&self, owner: &Uuid) -> Result<u64, TestError> {
        Ok(u64::try_from(self.receipts(*owner).await?)?)
    }

    async fn expire_replay_records(&self, owner: &Uuid) -> Result<(), TestError> {
        sqlx::query(
            "UPDATE baukit_idempotency_receipts
             SET expires_at = expires_at - interval '30 days', forget_at = forget_at - interval '30 days'
             WHERE owner = $1",
        )
        .bind(owner.to_string())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn purge_expired(&self, limit: NonZeroU32) -> Result<u64, TestError> {
        Ok(purge_idempotency_receipts(&self.pool, Timestamp::now(), limit).await?)
    }

    async fn erase_owner(&self, owner: &Uuid) -> Result<(), TestError> {
        erase_owner_idempotency_receipts(&self.pool, &owner.to_string()).await?;
        sqlx::query("DELETE FROM owners WHERE id = $1")
            .bind(owner)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn discard_transient_state(&self) -> Result<(), TestError> {
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn postgres_receipts_pass_the_replay_conformance_check() -> Result<(), TestError> {
    let shop = Shop::start().await?;
    let inputs = ReplayConformanceInputs {
        input: r#"{"title":"milk","done":false}"#.to_owned(),
        equivalent_input: r#"{ "done": false, "title": "milk" }"#.to_owned(),
        changed_input: r#"{"title":"bread","done":false}"#.to_owned(),
        secondary_input: r#"{"reason":"old"}"#.to_owned(),
    };
    assert_replay_safe_mutation_conformance(&shop, &inputs).await;
    Ok(())
}
