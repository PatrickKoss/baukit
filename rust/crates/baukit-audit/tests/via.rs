use baukit_audit::Via;
use serde_json::json;
use uuid::Uuid;

#[test]
fn via_keeps_its_wire_form() -> Result<(), serde_json::Error> {
    let id = Uuid::from_u128(7);
    for (via, wire) in [
        (Via::Session, json!({"kind": "session"})),
        (Via::ApiToken(id), json!({"kind": "api_token", "id": id})),
        (
            Via::OauthClient(id),
            json!({"kind": "oauth_client", "id": id}),
        ),
        (Via::System, json!({"kind": "system"})),
    ] {
        assert_eq!(serde_json::to_value(via)?, wire);
        assert_eq!(serde_json::from_value::<Via>(wire)?, via);
    }
    Ok(())
}

#[test]
fn a_credential_without_its_id_is_refused() {
    for kind in ["api_token", "oauth_client", "browser"] {
        assert!(serde_json::from_value::<Via>(json!({ "kind": kind })).is_err());
    }
}
