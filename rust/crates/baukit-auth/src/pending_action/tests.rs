use std::collections::BTreeSet;

use axum::response::IntoResponse as _;
use serde_json::json;

use super::*;
use crate::{ApiToken, Principal, client_grant::ManageUrl};

const NOTES_DELETE: Permission = Permission::new("notes:delete").askable();
const NOTES_READ: Permission = Permission::new("notes:read");
const OWNER: Uuid = Uuid::from_u128(1);

fn agent() -> Caller {
    Caller::from_principal(&Principal::from_stored_api_token(
        "alice",
        ApiToken {
            id: Uuid::from_u128(7),
            owner_id: OWNER,
            name: "CLI".to_owned(),
            display_prefix: "bk_test".to_owned(),
            grants: BTreeSet::from(["notes:delete".to_owned()]),
            ask_first: BTreeSet::from(["notes:delete".to_owned()]),
            write_limit_per_day: None,
            spend_limit_per_day: None,
            resources: crate::access::ChosenObjects::default(),
            created_at: Timestamp::UNIX_EPOCH,
            expires_at: None,
            last_used_at: None,
            revoked_at: None,
        },
    ))
}

fn question(kind: &str, payload: Value) -> Result<NewPendingAction, NewPendingActionError> {
    NewPendingAction::new(OWNER, &agent(), kind, &[NOTES_DELETE], payload)
}

#[test]
fn the_same_question_has_the_same_hash_and_another_version_has_not() {
    let hash = |kind: &str, payload: Value| *question(kind, payload).unwrap().payload_hash();
    let first = hash("note.delete", json!({"noteId": "a", "version": 1}));
    assert_eq!(
        first,
        hash("note.delete", json!({"version": 1, "noteId": "a"}))
    );
    assert_ne!(
        first,
        hash("note.delete", json!({"noteId": "a", "version": 2}))
    );
    assert_ne!(
        first,
        hash("note.archive", json!({"noteId": "a", "version": 1}))
    );
    let more = NewPendingAction::new(
        OWNER,
        &agent(),
        "note.delete",
        &[NOTES_DELETE, NOTES_READ],
        json!({"noteId": "a", "version": 1}),
    );
    assert_ne!(&first, more.unwrap().payload_hash());
}

#[test]
fn a_question_that_no_store_can_keep_is_refused() {
    use NewPendingActionError as Refused;
    let session = Caller::from_principal(&Principal::new("alice").with_session());
    let unknown = Caller::from_principal(&Principal::new("alice"));
    for caller in [session, unknown] {
        let asked =
            NewPendingAction::new(OWNER, &caller, "note.delete", &[NOTES_DELETE], json!({}));
        assert_eq!(asked, Err(Refused::NoCredential));
    }
    let none = NewPendingAction::new(OWNER, &agent(), "note.delete", &[], json!({}));
    assert_eq!(none, Err(Refused::InvalidPermissions));
    for kind in ["", "Note delete", &"k".repeat(65)] {
        assert_eq!(question(kind, json!({})), Err(Refused::InvalidKind));
    }
    for payload in [
        json!({"text": "a\0b"}),
        json!([{"a\0b": 1}]),
        json!(1e300),
        json!("x".repeat(MAX_PENDING_ACTION_PAYLOAD - 1)),
        json!(vec![1; MAX_PENDING_ACTION_PAYLOAD / 3 + 1]),
    ] {
        assert_eq!(
            question("note.delete", payload),
            Err(Refused::InvalidPayload)
        );
    }
    let largest = json!("x".repeat(MAX_PENDING_ACTION_PAYLOAD - 2));
    assert!(question("note.delete", largest).is_ok());
}

#[test]
fn only_an_unexpired_pending_action_is_open() {
    let now = Timestamp::UNIX_EPOCH;
    let action = question("note.delete", json!({"noteId": "a"}))
        .unwrap()
        .into_action(Uuid::from_u128(2), now);
    let end = now + PENDING_ACTION_LIFETIME;
    assert!(
        action
            .check_open_at(end - SignedDuration::from_nanos(1))
            .is_ok()
    );
    assert!(matches!(
        action.check_open_at(end),
        Err(PendingActionError::Decided(PendingActionState::Cancelled))
    ));
    for state in [
        PendingActionState::Done,
        PendingActionState::Rejected,
        PendingActionState::Cancelled,
    ] {
        let decided = action.clone().decided(state, now);
        assert_eq!(decided.payload, None);
        assert_eq!(decided.decided_at, Some(now));
        assert!(matches!(
            decided.check_open_at(now),
            Err(PendingActionError::Decided(answer)) if answer == state
        ));
    }
}

#[test]
fn debug_output_hides_the_payload() {
    let question = question("note.delete", json!({"text": "private words"})).unwrap();
    assert!(!format!("{question:?}").contains("private words"));
    let action = question.into_action(Uuid::from_u128(2), Timestamp::UNIX_EPOCH);
    let shown = format!("{action:?}");
    assert!(shown.contains("[REDACTED]"));
    assert!(!shown.contains("private words"));
}

#[tokio::test]
async fn the_agent_learns_where_the_user_approves() {
    let action = question("note.delete", json!({}))
        .unwrap()
        .into_action(Uuid::from_u128(2), Timestamp::UNIX_EPOCH);
    let page = ManageUrl::new("https://app.example/connections").expect("valid page");
    let answer = ApprovalRequired::new(&action, &agent()).with_manage_url(&page);
    let response = answer.into_response();
    assert_eq!(response.status(), axum::http::StatusCode::ACCEPTED);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let body = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["code"], "approval_required");
    assert_eq!(body["actionId"], json!(action.id));
    assert_eq!(body["expiresAt"], "1970-01-02T00:00:00Z");
    assert_eq!(body["manageUrl"], "https://app.example/connections");
}

#[test]
fn the_object_of_a_question_counts_per_kind_and_only_when_it_is_named() {
    let about = |kind: &str, object: &str| {
        let question = question(kind, json!({})).unwrap().about(object);
        *question.object_hash().unwrap()
    };
    assert_eq!(about("note.delete", "a"), about("note.delete", "a"));
    assert_ne!(about("note.delete", "a"), about("note.delete", "b"));
    assert_ne!(about("note.delete", "a"), about("note.send", "a"));
    let unnamed = question("note.delete", json!({})).unwrap();
    assert_eq!(unnamed.object_hash(), None);
}
