use std::sync::Arc;

use axum::{
    Router,
    body::{Body, to_bytes},
    extract::{Request, State},
    http::header,
    middleware::{self, Next},
    response::Response,
};
use baukit_test::{ObservedResponse, assert_response_matches_openapi};
use serde_json::Value;

const RESPONSE_LIMIT: usize = 16 * 1024 * 1024;

/// Wraps `router` so that every response to a documented operation, error envelopes included,
/// must match the operation's responses in `document`. Routes outside the document pass through.
/// Object schemas that do not say otherwise are closed, so a field the document does not
/// declare fails the test.
pub fn conforming(router: Router, mut document: Value) -> Router {
    close_objects(&mut document);
    router.layer(middleware::from_fn_with_state(
        Arc::new(document),
        check_response,
    ))
}

fn close_objects(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            if fields.contains_key("properties") && !fields.contains_key("additionalProperties") {
                fields.insert("additionalProperties".to_owned(), Value::Bool(false));
            }
            fields.values_mut().for_each(close_objects);
        }
        Value::Array(items) => items.iter_mut().for_each(close_objects),
        _ => {}
    }
}

async fn check_response(
    State(document): State<Arc<Value>>,
    request: Request,
    next: Next,
) -> Response {
    let method = request.method().as_str().to_lowercase();
    let template = documented_template(&document, request.uri().path(), &method);
    let response = next.run(request).await;
    let Some(template) = template else {
        return response;
    };
    let (parts, body) = response.into_parts();
    let body = to_bytes(body, RESPONSE_LIMIT).await;
    assert!(
        body.is_ok(),
        "{method} {template}: unreadable body: {body:?}"
    );
    let body = body.unwrap_or_default();
    let content_type = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok());
    assert_response_matches_openapi(
        &document,
        &ObservedResponse {
            method: &method,
            path: &template,
            status: parts.status.as_u16(),
            content_type,
            body: &body,
        },
    );
    Response::from_parts(parts, Body::from(body))
}

fn documented_template(document: &Value, path: &str, method: &str) -> Option<String> {
    let actual: Vec<&str> = path.split('/').collect();
    document["paths"]
        .as_object()?
        .iter()
        .filter_map(|(template, operations)| {
            let expected: Vec<&str> = template.split('/').collect();
            let matches = expected.len() == actual.len()
                && expected.iter().zip(&actual).all(|(expected, actual)| {
                    (expected.starts_with('{') && !actual.is_empty()) || expected == actual
                });
            let parameters = expected
                .iter()
                .filter(|segment| segment.starts_with('{'))
                .count();
            matches.then_some((parameters, template, operations))
        })
        .min_by_key(|(parameters, _, _)| *parameters)
        .filter(|(_, _, operations)| operations.get(method).is_some())
        .map(|(_, template, _)| template.clone())
}
