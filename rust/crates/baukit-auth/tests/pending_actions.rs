use std::{collections::BTreeSet, num::NonZeroU32, time::Duration};

use baukit_auth::{
    ask_first::AskFirstChange,
    client_grant::{ClientGrantChange, LimitChange, RecheckError},
    pending_action::{
        MAX_OPEN_PENDING_ACTIONS, PENDING_ACTION_LIFETIME, PendingAction, PendingActionError,
        PendingActionState, PendingActionStore as _, claim_approved_send,
        erase_owner_pending_actions, purge_pending_actions, repeat_approved_send,
    },
};
use baukit_core::clock::Clock as _;
use baukit_test::PostgresTestContainer;
use jiff::SignedDuration;
use sqlx::PgPool;
use uuid::Uuid;

mod answers;
mod chosen;
mod previous_release;
mod sends;

use crate::{
    credential_recheck::{fixture, instant, note_count, owner, wait_for_blocked_update},
    pending_notes::{
        NOTES_DELETE, NOTES_READ, Product, TestError, credential_id, prepare, question, session,
    },
};

async fn product() -> Result<(PostgresTestContainer, Product), TestError> {
    let (container, pool) = fixture().await?;
    prepare(&pool).await?;
    let product = Product::new(&pool, instant())?;
    Ok((container, product))
}

fn decided<T: std::fmt::Debug>(outcome: Result<T, PendingActionError>) -> PendingActionState {
    match outcome {
        Err(PendingActionError::Decided(state)) => state,
        other => panic!("expected a decided action, got {other:?}"),
    }
}

async fn stored_state(pool: &PgPool, id: Uuid) -> Result<(String, bool), TestError> {
    Ok(
        sqlx::query_as("SELECT state, payload IS NOT NULL FROM pending_actions WHERE id = $1")
            .bind(id)
            .fetch_one(pool)
            .await?,
    )
}

impl Product {
    async fn ask_to_delete(
        &self,
        owner_id: Uuid,
        caller: &baukit_auth::access::Caller,
    ) -> Result<(Uuid, PendingAction), TestError> {
        let note_id = self.add_note(owner_id).await?;
        let asked = self
            .actions
            .ask(question(owner_id, caller, note_id, 1)?)
            .await?;
        Ok((note_id, asked))
    }
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_delete_waits_and_two_approvals_run_it_once() -> Result<(), TestError> {
    let (_container, product) = product().await?;
    let owner_id = owner(&product.pool).await?;
    for (count, caller) in [
        product.asking_assistant(owner_id).await?,
        product.asking_token(owner_id).await?,
    ]
    .into_iter()
    .enumerate()
    {
        assert!(caller.asks_first(NOTES_DELETE));
        let (note_id, action) = product.ask_to_delete(owner_id, &caller).await?;
        let again = product
            .actions
            .ask(question(owner_id, &caller, note_id, 1)?)
            .await?;
        assert_eq!(again, action);
        assert_eq!(note_count(&product.pool, owner_id).await?, 1);
        assert_eq!(product.writes(owner_id).await?, i64::try_from(count)?);

        let approver = session();
        let (first, second) = tokio::join!(
            product.actions.approve(&approver, owner_id, action.id),
            product.actions.approve(&approver, owner_id, action.id),
        );
        let (done, late) = if first.is_ok() {
            (first?, second)
        } else {
            (second?, first)
        };
        assert_eq!(done.state, PendingActionState::Done);
        assert_eq!(done.payload, None);
        assert_eq!(decided(late), PendingActionState::Done);
        assert_eq!(note_count(&product.pool, owner_id).await?, 0);
        let entry = (note_id, credential_id(action.via));
        assert_eq!(
            product
                .log(owner_id)
                .await?
                .iter()
                .filter(|e| **e == entry)
                .count(),
            1
        );
        assert_eq!(product.writes(owner_id).await?, i64::try_from(count)? + 1);
        assert_eq!(
            product.actions.list_for_owner(&session(), owner_id).await?[0],
            done
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_second_account_finds_no_action() -> Result<(), TestError> {
    let (_container, product) = product().await?;
    let (alice, bob) = (owner(&product.pool).await?, owner(&product.pool).await?);
    let caller = product.asking_assistant(alice).await?;
    let (_, action) = product.ask_to_delete(alice, &caller).await?;

    assert_eq!(product.actions.list_for_owner(&session(), bob).await?, []);
    for refused in [
        product.actions.approve(&session(), bob, action.id).await,
        product.actions.reject(&session(), bob, action.id).await,
        product
            .actions
            .approve(&session(), alice, Uuid::now_v7())
            .await,
    ] {
        assert!(matches!(refused, Err(PendingActionError::NotFound)));
    }
    assert_eq!(
        product.actions.list_for_owner(&session(), alice).await?,
        std::slice::from_ref(&action)
    );
    assert_eq!(product.actions.export_for_owner(bob).await?, []);
    product
        .actions
        .approve(&session(), alice, action.id)
        .await?;
    let claim = |owner_id| claim_approved_send(&product.pool, owner_id, action.id, &product.clock);
    assert_eq!(claim(bob).await?, None);
    assert!(claim(alice).await?.is_some());
    let mut connection = product.pool.acquire().await?;
    let refused = repeat_approved_send(&mut connection, bob, action.id, &[], &product.clock).await;
    assert!(matches!(refused, Err(RecheckError::PermissionDenied)));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_revoke_cancels_what_waits() -> Result<(), TestError> {
    let (_container, product) = product().await?;
    let owner_id = owner(&product.pool).await?;
    for caller in [
        product.asking_assistant(owner_id).await?,
        product.asking_token(owner_id).await?,
    ] {
        let (_, action) = product.ask_to_delete(owner_id, &caller).await?;
        product.end(owner_id, action.via).await?;
        let listed = product.actions.list_for_owner(&session(), owner_id).await?;
        assert!(listed.iter().all(|listed| listed.id != action.id));
        assert_eq!(
            stored_state(&product.pool, action.id).await?,
            ("pending".to_owned(), true)
        );
        for _ in 0..2 {
            let refused = product
                .actions
                .approve(&session(), owner_id, action.id)
                .await;
            assert_eq!(decided(refused), PendingActionState::Cancelled);
        }
        assert_eq!(
            stored_state(&product.pool, action.id).await?,
            ("cancelled".to_owned(), false)
        );
    }
    assert_eq!(note_count(&product.pool, owner_id).await?, 2);
    assert_eq!(product.log(owner_id).await?, []);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_changed_object_a_reached_limit_and_a_missing_permission_leave_the_action_open()
-> Result<(), TestError> {
    let (_container, product) = product().await?;
    let owner_id = owner(&product.pool).await?;
    let caller = product.asking_assistant(owner_id).await?;
    let grant_id = credential_id(caller.via().ok_or("a grant")?);
    let (note_id, action) = product.ask_to_delete(owner_id, &caller).await?;
    let approver = session();
    let approve = || product.actions.approve(&approver, owner_id, action.id);

    let set_version = async |version: i64| {
        sqlx::query("UPDATE notes SET version = $2 WHERE id = $1")
            .bind(note_id)
            .bind(version)
            .execute(&product.pool)
            .await
    };
    set_version(2).await?;
    assert!(matches!(approve().await, Err(PendingActionError::Outdated)));
    set_version(1).await?;

    let change = |permissions: &[_], limit| ClientGrantChange {
        write_limit_per_day: limit,
        ..product.change(permissions, AskFirstChange::keep())
    };
    let without = change(&[NOTES_READ], LimitChange::Keep);
    product.grants.change(owner_id, grant_id, without).await?;
    let refused = approve().await;
    assert!(matches!(refused, Err(PendingActionError::PermissionDenied)));

    let limited = change(
        &[NOTES_READ, NOTES_DELETE],
        LimitChange::Set(NonZeroU32::MIN),
    );
    product.grants.change(owner_id, grant_id, limited).await?;
    let (_, other) = product.ask_to_delete(owner_id, &caller).await?;
    product
        .actions
        .approve(&session(), owner_id, other.id)
        .await?;
    let refused = approve().await;
    assert!(matches!(refused, Err(PendingActionError::LimitReached(_))));

    assert_eq!(product.log(owner_id).await?.len(), 1);
    assert_eq!(
        product.actions.list_for_owner(&session(), owner_id).await?[0],
        action
    );
    let unlimited = change(&[NOTES_READ, NOTES_DELETE], LimitChange::Remove);
    product.grants.change(owner_id, grant_id, unlimited).await?;
    assert_eq!(approve().await?.state, PendingActionState::Done);
    assert_eq!(note_count(&product.pool, owner_id).await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_rejected_or_expired_action_never_runs() -> Result<(), TestError> {
    let (_container, product) = product().await?;
    let owner_id = owner(&product.pool).await?;
    let caller = product.asking_assistant(owner_id).await?;
    let (_, rejected) = product.ask_to_delete(owner_id, &caller).await?;
    let answer = product
        .actions
        .reject(&session(), owner_id, rejected.id)
        .await?;
    assert_eq!(answer.state, PendingActionState::Rejected);
    assert_eq!(answer.payload, None);

    let (note_id, expired) = product.ask_to_delete(owner_id, &caller).await?;
    product.clock.advance(PENDING_ACTION_LIFETIME);
    for (id, state) in [
        (rejected.id, PendingActionState::Rejected),
        (expired.id, PendingActionState::Cancelled),
    ] {
        assert_eq!(
            decided(product.actions.approve(&session(), owner_id, id).await),
            state
        );
        assert_eq!(
            decided(product.actions.reject(&session(), owner_id, id).await),
            state
        );
    }
    assert_eq!(note_count(&product.pool, owner_id).await?, 2);

    let asked = product
        .actions
        .ask(question(owner_id, &caller, note_id, 1)?)
        .await?;
    assert_ne!(asked.id, expired.id);
    assert_eq!(
        stored_state(&product.pool, expired.id).await?,
        ("cancelled".to_owned(), false)
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn one_credential_has_a_limited_number_of_open_questions() -> Result<(), TestError> {
    let (_container, product) = product().await?;
    let owner_id = owner(&product.pool).await?;
    let caller = product.asking_assistant(owner_id).await?;
    let ask = |caller, version: i64| {
        let note_id = Uuid::from_u128(u128::from(version.unsigned_abs()));
        let question = question(owner_id, caller, note_id, 1);
        async { Ok::<_, TestError>(product.actions.ask(question?).await) }
    };
    let last = i64::try_from(MAX_OPEN_PENDING_ACTIONS)? - 1;
    for version in 0..last {
        ask(&caller, version).await??;
    }
    let (first, second) = tokio::join!(ask(&caller, last), ask(&caller, last + 1));
    let outcomes = [first?, second?];
    assert_eq!(outcomes.iter().filter(|outcome| outcome.is_ok()).count(), 1);
    assert!(
        outcomes
            .iter()
            .any(|outcome| matches!(outcome, Err(PendingActionError::TooMany)))
    );
    ask(&caller, 0).await??;
    let token = product.asking_token(owner_id).await?;
    ask(&token, 0).await??;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_write_that_did_not_ask_is_refused_after_the_user_turns_asking_on()
-> Result<(), TestError> {
    let (_container, product) = product().await?;
    let owner_id = owner(&product.pool).await?;
    let id = credential_id(product.assistant(owner_id).await?.via().ok_or("a grant")?);
    let trusted = AskFirstChange::set(Vec::<String>::new());
    let trusted = product.change(&[NOTES_READ, NOTES_DELETE], trusted);
    product.grants.change(owner_id, id, trusted).await?;
    let caller = product.assistant(owner_id).await?;
    assert!(!caller.asks_first(NOTES_DELETE));

    let asking = AskFirstChange::set(["notes:delete"]);
    let asking = product.change(&[NOTES_READ, NOTES_DELETE], asking);
    product.grants.change(owner_id, id, asking).await?;
    let mut transaction = product.pool.begin().await?;
    let refused = caller
        .recheck(&mut transaction, owner_id, &[NOTES_DELETE], &product.clock)
        .await;
    let Err(RecheckError::MustAskFirst(denial)) = refused else {
        panic!("expected a refusal, got {refused:?}");
    };
    assert_eq!(denial.permissions(), ["notes:delete"]);
    transaction.rollback().await?;
    assert_eq!(product.writes(owner_id).await?, 0);

    let kept = product.change(&[NOTES_READ, NOTES_DELETE], AskFirstChange::keep());
    let kept = product.grants.change(owner_id, id, kept).await?;
    assert_eq!(kept.ask_first, BTreeSet::from(["notes:delete".to_owned()]));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_revoke_that_waits_for_an_approval_does_not_stop_it() -> Result<(), TestError> {
    let (_container, product) = product().await?;
    let owner_id = owner(&product.pool).await?;
    let caller = product.asking_assistant(owner_id).await?;
    let (_, action) = product.ask_to_delete(owner_id, &caller).await?;
    let mut held = product.pool.begin().await?;
    sqlx::query("SELECT 1 FROM pending_actions WHERE id = $1 FOR UPDATE")
        .bind(action.id)
        .execute(&mut *held)
        .await?;
    let actions = product.actions.clone();
    let approving =
        tokio::spawn(async move { actions.approve(&session(), owner_id, action.id).await });
    wait_for_blocked_update(&product.pool).await?;
    let revoke = product.end(owner_id, action.via);
    tokio::time::timeout(Duration::from_secs(20), revoke).await??;
    held.commit().await?;
    assert_eq!(decided(approving.await?), PendingActionState::Cancelled);
    assert_eq!(note_count(&product.pool, owner_id).await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_purge_drops_old_payloads_and_later_the_rows() -> Result<(), TestError> {
    let (_container, product) = product().await?;
    let owner_id = owner(&product.pool).await?;
    let caller = product.asking_assistant(owner_id).await?;
    let (_, action) = product.ask_to_delete(owner_id, &caller).await?;
    let mut connection = product.pool.acquire().await?;
    let limit = NonZeroU32::new(10).ok_or("a limit")?;
    let month = SignedDuration::from_hours(30 * 24);
    let asked = instant();
    let expiry = asked + PENDING_ACTION_LIFETIME;

    for (now, touched, state) in [
        (expiry - SignedDuration::from_secs(1), 0, ("pending", true)),
        (expiry, 1, ("cancelled", false)),
        (expiry + month, 0, ("cancelled", false)),
    ] {
        let purged = purge_pending_actions(&mut connection, now, now - month, limit).await?;
        assert_eq!(purged, touched);
        let (stored, has_payload) = stored_state(&product.pool, action.id).await?;
        assert_eq!((stored.as_str(), has_payload), state);
    }
    let later = expiry + month + SignedDuration::from_secs(1);
    let purged = purge_pending_actions(&mut connection, later, later - month, limit).await?;
    assert_eq!(purged, 1);
    assert_eq!(
        erase_owner_pending_actions(&product.pool, owner_id).await?,
        0
    );

    product.ask_to_delete(owner_id, &caller).await?;
    assert_eq!(
        erase_owner_pending_actions(&product.pool, Uuid::now_v7()).await?,
        0
    );
    assert_eq!(
        erase_owner_pending_actions(&product.pool, owner_id).await?,
        1
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_action_that_expires_while_its_approval_waits_does_not_run() -> Result<(), TestError> {
    let (_container, product) = product().await?;
    let owner_id = owner(&product.pool).await?;
    let caller = product.asking_assistant(owner_id).await?;
    let (_, action) = product.ask_to_delete(owner_id, &caller).await?;
    let mut held = product.pool.begin().await?;
    sqlx::query("SELECT 1 FROM pending_actions WHERE id = $1 FOR UPDATE")
        .bind(action.id)
        .execute(&mut *held)
        .await?;
    let actions = product.actions.clone();
    let approving =
        tokio::spawn(async move { actions.approve(&session(), owner_id, action.id).await });
    wait_for_blocked_update(&product.pool).await?;
    product.clock.advance(PENDING_ACTION_LIFETIME);
    held.commit().await?;
    assert_eq!(decided(approving.await?), PendingActionState::Cancelled);
    assert_eq!(note_count(&product.pool, owner_id).await?, 1);
    Ok(())
}
