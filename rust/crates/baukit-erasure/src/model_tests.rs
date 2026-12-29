use super::*;
use serde_json::Value;
#[test]
fn receipts_match_shared_wire_vectors() {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct ReceiptVector {
        name: String,
        http_status: u16,
        receipt: Value,
    }
    #[derive(Deserialize)]
    struct Vectors {
        cases: Vec<ReceiptVector>,
    }
    let vectors: Vectors = serde_json::from_str(include_str!(
        "../../../../fixtures/erasure/receipts-v1.json"
    ))
    .expect("shared erasure receipts");
    for vector in vectors.cases {
        let receipt: ErasureOutcome =
            serde_json::from_value(vector.receipt.clone()).expect("receipt");
        assert_eq!(
            receipt.status_code().as_u16(),
            vector.http_status,
            "{}",
            vector.name
        );
        assert_eq!(
            serde_json::to_value(receipt).expect("receipt"),
            vector.receipt,
            "{}",
            vector.name
        );
    }
}
#[test]
fn shared_wire_receipts_require_operation_ids() {
    let vectors: Value = serde_json::from_str(include_str!(
        "../../../../fixtures/erasure/receipts-v1.json"
    ))
    .expect("shared receipts");
    for vector in vectors["cases"].as_array().expect("receipt cases") {
        let mut receipt = vector["receipt"].clone();
        receipt
            .as_object_mut()
            .expect("receipt object")
            .remove("operationId");
        assert!(serde_json::from_value::<ErasureOutcome>(receipt.clone()).is_err());
        receipt["operationId"] = Value::Null;
        assert!(serde_json::from_value::<ErasureOutcome>(receipt).is_err());
    }
}

#[test]
fn outcomes_use_contract_status_codes_and_camel_case() {
    let mut outcome = ErasureOutcome {
        status: ErasureState::Pending,
        operation_id: Uuid::nil(),
        completed_at: None,
    };
    assert_eq!(outcome.status_code(), StatusCode::ACCEPTED);
    assert_eq!(
        serde_json::to_value(&outcome).expect("serialize"),
        serde_json::json!({"status":"pending", "operationId":Uuid::nil()})
    );
    outcome.status = ErasureState::Completed;
    outcome.completed_at = Some(Timestamp::now());
    assert_eq!(outcome.status_code(), StatusCode::OK);
    assert!(serde_json::to_value(outcome).expect("serialize")["completedAt"].is_string());
}

#[test]
fn a_database_outage_holds_back_every_route() {
    let key_store = ManagedKeyError::from(sqlx::Error::PoolTimedOut);
    let job_store = StoreError::Database(sqlx::Error::PoolClosed);
    for error in [
        ErasureError::Database(sqlx::Error::PoolTimedOut),
        ErasureError::Database(sqlx::Error::Io(
            std::io::ErrorKind::ConnectionRefused.into(),
        )),
        ErasureError::Jobs(job_store),
        ErasureError::HashKeys(key_store),
        ErasureError::Audit(sqlx::Error::PoolTimedOut.into()),
    ] {
        let name = format!("{error:?}");
        let response = error.into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE, "{name}");
        let header = |name| response.headers().get(name).map(|value| value.as_bytes());
        assert_eq!(header(axum::http::header::RETRY_AFTER), Some(&b"5"[..]));
        assert_eq!(
            header(baukit_http::X_BAUKIT_UNAVAILABLE_SCOPE),
            Some(&b"service"[..])
        );
    }
}

#[test]
fn a_failure_that_waiting_does_not_repair_is_internal() {
    for error in [
        ErasureError::Database(sqlx::Error::RowNotFound),
        ErasureError::HashKeys(ManagedKeyError::InvalidRootKey),
        ErasureError::Configuration,
        ErasureError::NoWriteFence,
        ErasureError::OperationFailed,
    ] {
        let name = format!("{error:?}");
        assert_eq!(
            error.into_response().status(),
            StatusCode::INTERNAL_SERVER_ERROR,
            "{name}"
        );
    }
}

#[test]
fn an_erased_profile_is_found_behind_the_errors_of_a_store() {
    let refused = |error| AuditError::Store(Box::new(error));
    assert!(is_profile_erased(&ErasureError::ProfileErased));
    assert!(is_profile_erased(&refused(ErasureError::ProfileErased)));
    assert!(!is_profile_erased(&refused(ErasureError::Configuration)));
    assert!(!is_profile_erased(&AuditError::from(
        sqlx::Error::RowNotFound
    )));
}

#[test]
fn an_erased_profile_gets_a_bearer_challenge() {
    let response = ErasureError::ProfileErased.into_response();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        response.headers()[axum::http::header::WWW_AUTHENTICATE],
        "Bearer error=\"invalid_token\", error_description=\"profile erased\""
    );
}
