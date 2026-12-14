use axum::{Router, body::Bytes, http::StatusCode, routing::post};

/// Takes the delivery events of the parcel carrier.
pub fn carrier_events() -> Router {
    Router::new().route("/hooks/carrier", post(accept))
}

async fn accept(body: Bytes) -> StatusCode {
    if body.is_empty() {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::ACCEPTED
    }
}
