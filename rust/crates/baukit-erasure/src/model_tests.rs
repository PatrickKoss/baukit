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
