//! Who may answer a question, and what the agent can ask after an answer.

use baukit_auth::{
    ApiToken, Principal,
    access::Caller,
    pending_action::{NewPendingAction, NewPendingActionError, REJECTED_QUESTION_PAUSE},
};

use super::*;

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn only_a_session_that_may_do_it_itself_answers() -> Result<(), TestError> {
    let (_container, product) = product().await?;
    let owner_id = owner(&product.pool).await?;
    let agent = product.asking_assistant(owner_id).await?;
    let (_, action) = product.ask_to_delete(owner_id, &agent).await?;
    let member = session().with_user_permissions(["notes:read"]);
    for approver in [&agent, &member] {
        let refused = product.actions.approve(approver, owner_id, action.id).await;
        assert!(matches!(refused, Err(PendingActionError::PermissionDenied)));
    }
    let refused = product.actions.reject(&agent, owner_id, action.id).await;
    assert!(matches!(refused, Err(PendingActionError::PermissionDenied)));
    let refused = product.actions.list_for_owner(&agent, owner_id).await;
    assert!(matches!(refused, Err(PendingActionError::PermissionDenied)));

    let listed = product.actions.list_for_owner(&member, owner_id).await?;
    assert_eq!(listed, std::slice::from_ref(&action));
    let approved = product
        .actions
        .approve(&session(), owner_id, action.id)
        .await?;
    assert_eq!(approved.state, PendingActionState::Done);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_answer_is_recorded_once_with_the_action() -> Result<(), TestError> {
    let (_container, product) = product().await?;
    let owner_id = owner(&product.pool).await?;
    let agent = product.asking_assistant(owner_id).await?;
    let (_, approved) = product.ask_to_delete(owner_id, &agent).await?;
    let (_, rejected) = product.ask_to_delete(owner_id, &agent).await?;
    let actions = &product.actions;
    actions.approve(&session(), owner_id, approved.id).await?;
    actions.reject(&session(), owner_id, rejected.id).await?;
    let again = actions.reject(&session(), owner_id, rejected.id).await;
    assert_eq!(decided(again), PendingActionState::Rejected);

    let ran: Vec<Uuid> = sqlx::query_scalar("SELECT action_id FROM note_log")
        .fetch_all(&product.pool)
        .await?;
    assert_eq!(ran, [approved.id]);
    let refused: Vec<(Uuid, Uuid, String, bool)> =
        sqlx::query_as("SELECT action_id, credential_id, kind, has_payload FROM rejection_log")
            .fetch_all(&product.pool)
            .await?;
    let entry = (
        rejected.id,
        credential_id(rejected.via),
        rejected.kind,
        false,
    );
    assert_eq!(refused, [entry]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_rejected_question_is_refused_for_a_day() -> Result<(), TestError> {
    let (_container, product) = product().await?;
    let owner_id = owner(&product.pool).await?;
    let agent = product.asking_assistant(owner_id).await?;
    let token = product.asking_token(owner_id).await?;
    let (note_id, rejected) = product.ask_to_delete(owner_id, &agent).await?;
    product
        .actions
        .reject(&session(), owner_id, rejected.id)
        .await?;

    let ask = async |caller: &Caller, version| {
        let question = question(owner_id, caller, note_id, version)?;
        Ok::<_, TestError>(product.actions.ask(question).await)
    };
    for _ in 0..2 {
        let refused = ask(&agent, 1).await?;
        assert!(matches!(refused, Err(PendingActionError::Rejected)));
    }
    ask(&token, 1).await??;
    ask(&agent, 2).await??;
    product.clock.advance(REJECTED_QUESTION_PAUSE);
    ask(&agent, 1).await??;
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_new_question_replaces_the_older_one_about_the_same_object() -> Result<(), TestError> {
    let (_container, product) = product().await?;
    let owner_id = owner(&product.pool).await?;
    let agent = product.asking_assistant(owner_id).await?;
    let token = product.asking_token(owner_id).await?;
    let (note_id, first) = product.ask_to_delete(owner_id, &agent).await?;
    let (_, other) = product.ask_to_delete(owner_id, &agent).await?;
    let same = question(owner_id, &token, note_id, 1)?;
    let same = product.actions.ask(same).await?;

    let newer = question(owner_id, &agent, note_id, 2)?;
    let newer = product.actions.ask(newer).await?;
    let approved = product
        .actions
        .approve(&session(), owner_id, first.id)
        .await;
    assert_eq!(decided(approved), PendingActionState::Cancelled);
    assert_eq!(
        stored_state(&product.pool, first.id).await?,
        ("cancelled".to_owned(), false)
    );
    for id in [other.id, same.id, newer.id] {
        let state = stored_state(&product.pool, id).await?;
        assert_eq!(state, ("pending".to_owned(), true));
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn questions_of_ended_credentials_hide_no_open_one_and_stay_in_the_export()
-> Result<(), TestError> {
    let (_container, product) = product().await?;
    let owner_id = owner(&product.pool).await?;
    let agent = product.asking_assistant(owner_id).await?;
    let (_, open) = product.ask_to_delete(owner_id, &agent).await?;
    let ended = product.asking_token(owner_id).await?;
    let (_, sample) = product.ask_to_delete(owner_id, &ended).await?;
    product.end(owner_id, sample.via).await?;
    sqlx::query(
        "INSERT INTO pending_actions
             (id, owner_id, via_kind, credential_id, kind, permissions, payload, payload_hash,
              created_at, expires_at, state)
         SELECT gen_random_uuid(), owner_id, via_kind, credential_id, kind, permissions, payload,
                sha256(convert_to(number::text, 'UTF8')), created_at + interval '1 second',
                expires_at + interval '1 second', state
         FROM pending_actions, generate_series(1, 250) AS number WHERE id = $1",
    )
    .bind(sample.id)
    .execute(&product.pool)
    .await?;

    let listed = product.actions.list_for_owner(&session(), owner_id).await?;
    assert_eq!(listed, std::slice::from_ref(&open));
    let exported = product.actions.export_for_owner(owner_id).await?;
    assert_eq!(exported.len(), 252);
    assert!(exported.contains(&open));
    assert!(exported.iter().all(|action| action.payload.is_some()));
    Ok(())
}

#[test]
fn a_token_in_a_table_of_the_product_cannot_ask() {
    let owner_id = Uuid::from_u128(2);
    let token = ApiToken {
        id: Uuid::from_u128(1),
        owner_id,
        name: "CLI".to_owned(),
        display_prefix: "bk_test".to_owned(),
        grants: BTreeSet::from(["notes:delete".to_owned()]),
        ask_first: BTreeSet::from(["notes:delete".to_owned()]),
        write_limit_per_day: None,
        spend_limit_per_day: None,
        resources: baukit_auth::access::ChosenObjects::default(),
        created_at: instant(),
        expires_at: None,
        last_used_at: None,
        revoked_at: None,
    };
    let ask = |principal: Principal| {
        let caller = Caller::from_principal(&principal);
        let payload = serde_json::Value::Null;
        NewPendingAction::new(owner_id, &caller, "note.delete", &[NOTES_DELETE], payload)
    };
    let own = ask(Principal::from_api_token("alice", token.clone()));
    assert_eq!(own, Err(NewPendingActionError::OwnTokenTable));
    assert!(ask(Principal::from_stored_api_token("alice", token)).is_ok());
}
