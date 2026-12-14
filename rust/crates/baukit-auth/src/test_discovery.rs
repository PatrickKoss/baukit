use std::{future::Future, time::Duration};

use axum::{
    Router,
    http::{StatusCode, header::RETRY_AFTER},
    routing::get,
};
use baukit_egress::{EgressError, EgressRequest, GuardedClient};
use url::Url;

const TIME_LIMIT: Duration = Duration::from_secs(20);
const OUTAGE_PATH: &str = "/outage";

pub(crate) async fn within_time_limit<T>(test: impl Future<Output = T>) -> T {
    tokio::time::timeout(TIME_LIMIT, test)
        .await
        .expect("the test hangs")
}

/// A route that answers 503 with a `Retry-After`, which opens a breaker with one answer.
pub(crate) fn outage() -> Router {
    Router::new().route(
        OUTAGE_PATH,
        get(|| async { (StatusCode::SERVICE_UNAVAILABLE, [(RETRY_AFTER, "60")]) }),
    )
}

pub(crate) async fn open_breaker(client: &GuardedClient, origin: &str) {
    let url = Url::parse(&format!("{origin}{OUTAGE_PATH}")).expect("outage URL");
    let first = client.execute(EgressRequest::get(url.clone())).await;
    assert!(
        matches!(first, Err(EgressError::Status { .. })),
        "{first:?}"
    );
    let second = client.execute(EgressRequest::get(url)).await;
    assert!(
        matches!(second, Err(EgressError::CircuitOpen { .. })),
        "{second:?}"
    );
}
