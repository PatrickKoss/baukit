use super::*;
use crate::ports::SuiteStoreError;
use crate::services::SuiteServiceError;
use baukit_credential_vault::managed::ManagedKeyError;
use utoipa::OpenApi;
#[test]
fn delivery_error_codes_preserve_every_protocol_code() {
    for code in crate::SUITE_ERROR_CODES {
        let mapped = SuiteDeliveryFailureCode::from(*code);
        assert_eq!(mapped.as_str(), *code);
        assert_eq!(serde_json::to_value(mapped).expect("code"), *code);
    }
    assert_eq!(
        SuiteDeliveryFailureCode::from("unknown").as_str(),
        "internal_error"
    );
}
#[test]
fn openapi_error_codes_match_protocol() {
    let document = serde_json::to_value(SuiteOpenApi::openapi()).expect("OpenAPI");
    let schemas = &document["components"]["schemas"];
    assert_eq!(
        schemas["SuiteErrorCode"]["enum"],
        serde_json::json!(crate::SUITE_ERROR_CODES)
    );
    assert_eq!(
        schemas["SuiteErrorBody"]["properties"]["code"]["$ref"],
        "#/components/schemas/SuiteErrorCode"
    );
}
#[test]
fn openapi_uses_the_event_envelope_wire_name_and_generic_app_ids() {
    let document = serde_json::to_value(SuiteOpenApi::openapi()).expect("OpenAPI");
    let schemas = &document["components"]["schemas"];
    let properties = &schemas["SuiteEnvelope"]["properties"];
    assert!(properties.get("sourceApp").is_some());
    assert!(properties.get("source").is_none());
    assert!(
        schemas["StartRequest"]["properties"]["peerApp"]
            .get("enum")
            .is_none()
    );
    assert!(
        document["paths"]["/suite/inbound/{linkId}"]["post"]["responses"]["422"]["description"]
            .as_str()
            .expect("payload rejection description")
            .contains("suite_payload_invalid")
    );
    assert_eq!(document["paths"].as_object().expect("paths").len(), 15);
    assert!(
        schemas["PeerResponse"]["properties"]
            .get("mappableMetrics")
            .is_none()
    );
}
#[test]
fn openapi_keeps_date_time_and_date_formats_for_jiff_types() {
    let document = serde_json::to_value(SuiteOpenApi::openapi()).expect("OpenAPI");
    let schemas = &document["components"]["schemas"];
    let created_at = &schemas["DeliveryResponse"]["properties"]["createdAt"];
    assert_eq!(created_at["type"], "string");
    assert_eq!(created_at["format"], "date-time");
    let since = &schemas["ReplayRequest"]["properties"]["since"];
    assert_eq!(since["type"], "string");
    assert_eq!(since["format"], "date");
}
#[test]
fn openapi_documents_the_outage_answer_on_every_route() {
    let document = serde_json::to_value(SuiteOpenApi::openapi()).expect("OpenAPI");
    for (path, item) in document["paths"].as_object().expect("paths") {
        for (method, operation) in item.as_object().expect("path item") {
            assert!(operation["responses"]["503"].is_object(), "{method} {path}");
        }
    }
}
#[test]
fn a_refusal_of_the_product_answers_403_and_not_a_link_error() {
    let error = SuiteServiceError::from(SuiteStoreError::Refused);
    assert_eq!(error.code(), "forbidden");
    let response = HttpError::from(error).into_response();
    assert_eq!(response.status(), 403);
    assert!(!response.headers().contains_key("retry-after"));
}
#[test]
fn only_a_lost_database_holds_back_every_route() {
    let keys = |source: sqlx::Error| SuiteServiceError::Keys(ManagedKeyError::from(source));
    let from_product = |source: sqlx::Error| SuiteServiceError::Store(source.into());
    let sealed = SuiteStoreError::Unavailable("connection refused".to_owned());
    let cases = [
        (keys(sqlx::Error::PoolTimedOut), 503, Some("service")),
        (
            SuiteServiceError::Keys(ManagedKeyError::Storage(Box::new(sealed.clone()))),
            503,
            Some("service"),
        ),
        (SuiteServiceError::Store(sealed), 503, Some("service")),
        (
            SuiteServiceError::Store(SuiteStoreError::Timeout),
            503,
            None,
        ),
        (SuiteServiceError::RateLimiter, 503, None),
        (keys(sqlx::Error::RowNotFound), 500, None),
        (
            from_product(sqlx::Error::PoolTimedOut),
            503,
            Some("service"),
        ),
        (from_product(sqlx::Error::RowNotFound), 500, None),
        (
            from_product(sqlx::Error::ColumnNotFound("subject".to_owned())),
            500,
            None,
        ),
    ];
    for (error, status, scope) in cases {
        let name = format!("{error:?}");
        let code = error.code();
        let response = HttpError::from(error).into_response();
        let headers = response.headers();
        assert_eq!(response.status(), status, "{name}");
        assert_eq!(code == "suite_unavailable", status == 503, "{name}");
        assert_eq!(headers.contains_key("retry-after"), status == 503, "{name}");
        assert_eq!(
            headers
                .get(baukit_http::X_BAUKIT_UNAVAILABLE_SCOPE)
                .map(|value| value.as_bytes()),
            scope.map(str::as_bytes),
            "{name}"
        );
    }
}
