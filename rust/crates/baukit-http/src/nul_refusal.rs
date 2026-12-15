use std::{
    future::Future,
    pin::Pin,
    task::{Context, Poll},
};

use axum::{
    extract::Request,
    http::Uri,
    response::{IntoResponse, Response},
};
use baukit_core::limits::NulCharacter;
use tower::{Layer, Service};

use crate::ApiError;

const ENCODED_NUL: &str = "%00";
const ESCAPED_NUL_AFTER_BACKSLASH: &[u8] = b"u0000";

/// Answers `400 validation_failed` to a request whose path, query or JSON body holds a NUL
/// character, which PostgreSQL cannot store.
///
/// Add it to the product's router before [`finalize`](crate::finalize). The layer checks the URL
/// and tells [`ApiJson`](crate::ApiJson) to check the body. It never reads a body itself, so a
/// streamed upload stays a stream and every body limit stays as it is. A handler that reads its
/// body with another extractor, such as `Bytes` or `axum::Json`, checks the text on its own.
///
/// A route with its own rule for the character adds
/// `.layer(axum::Extension(NulInJson::Allowed))`.
#[must_use]
pub const fn refuse_nul() -> RefuseNulLayer {
    RefuseNulLayer
}

/// Whether [`ApiJson`](crate::ApiJson) accepts a NUL character in a string or an object key.
///
/// The extractor reads it from the request extensions. [`refuse_nul`] sets it to
/// [`Self::Refused`], and a route inside that layer can set it back.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum NulInJson {
    /// The handler gets the character and decides.
    #[default]
    Allowed,
    /// The extractor answers `400 validation_failed`.
    Refused,
}

/// The layer returned by [`refuse_nul`].
#[derive(Clone, Copy, Debug)]
pub struct RefuseNulLayer;

impl<S> Layer<S> for RefuseNulLayer {
    type Service = RefuseNul<S>;

    fn layer(&self, inner: S) -> Self::Service {
        RefuseNul { inner }
    }
}

/// The service produced by [`RefuseNulLayer`].
#[derive(Clone, Debug)]
pub struct RefuseNul<S> {
    inner: S,
}

impl<S> Service<Request> for RefuseNul<S>
where
    S: Service<Request, Response = Response>,
    S::Future: Send + 'static,
{
    type Response = Response;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Response, S::Error>> + Send>>;

    fn poll_ready(&mut self, context: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(context)
    }

    fn call(&mut self, mut request: Request) -> Self::Future {
        if holds_encoded_nul(request.uri()) {
            return Box::pin(async { Ok(refused("url").into_response()) });
        }
        request.extensions_mut().insert(NulInJson::Refused);
        Box::pin(self.inner.call(request))
    }
}

pub(crate) fn refused(field: &str) -> ApiError {
    ApiError::validation_field(field, NulCharacter.to_string())
}

fn holds_encoded_nul(uri: &Uri) -> bool {
    uri.path_and_query()
        .is_some_and(|target| target.as_str().contains(ENCODED_NUL))
}

/// Whether a string or a key of `json` holds an escaped NUL character. In valid JSON a backslash
/// only starts an escape inside a string, and the character has no unescaped form.
pub(crate) fn holds_escaped_nul(json: &str) -> bool {
    let mut rest = json.as_bytes();
    while let Some(backslash) = rest.iter().position(|byte| *byte == b'\\') {
        let escape = rest.get(backslash + 1..).unwrap_or_default();
        if escape.starts_with(ESCAPED_NUL_AFTER_BACKSLASH) {
            return true;
        }
        rest = escape.get(1..).unwrap_or_default();
    }
    false
}
