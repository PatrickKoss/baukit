use std::future::Future;

use axum::{body::Body, http::Request, middleware::Next, response::Response};
use baukit_erasure::with_system_writes;

/// Calls of a test that stand for a session route, but have no account to fence.
pub trait InSystemScope: Future + Sized {
    fn in_system_scope(self) -> impl Future<Output = Self::Output> {
        with_system_writes(self)
    }
}

impl<F: Future> InSystemScope for F {}

pub async fn system_scope(request: Request<Body>, next: Next) -> Response {
    next.run(request).in_system_scope().await
}
