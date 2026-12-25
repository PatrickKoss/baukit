use std::{fmt, future::Future, pin::Pin, sync::Arc};

use axum::{extract::Request, handler::Handler, response::Response};

trait DynRouteHandler<S>: Send + Sync {
    fn call(&self, request: Request, state: S) -> Pin<Box<dyn Future<Output = Response> + Send>>;
}

impl<F, R, S> DynRouteHandler<S> for F
where
    F: Fn(Request, S) -> R + Send + Sync,
    R: Future<Output = Response> + Send + 'static,
{
    fn call(&self, request: Request, state: S) -> Pin<Box<dyn Future<Output = Response> + Send>> {
        Box::pin(self(request, state))
    }
}

/// A route handler for the state `S` without the type of the function behind it.
///
/// [`erased`] creates it.
pub struct ErasedHandler<S>(Arc<dyn DynRouteHandler<S>>);

impl<S> Clone for ErasedHandler<S> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<S> fmt::Debug for ErasedHandler<S> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ErasedHandler")
            .finish_non_exhaustive()
    }
}

impl<S: Send + Sync + 'static> Handler<(), S> for ErasedHandler<S> {
    type Future = Pin<Box<dyn Future<Output = Response> + Send>>;

    fn call(self, request: Request, state: S) -> Self::Future {
        self.0.call(request, state)
    }
}

/// Hides the type of a route handler, so that a crate with many deep generic handlers
/// can compile faster.
///
/// axum wraps each handler in a chain of types, and the compiler proves for each of them that the
/// handler's whole future is [`Send`], with every service and database future inside. Handlers that
/// are generic over their ports go through that again for every set of ports. All erased handlers
/// of one state have the same type, so the compiler proves the chain once.
///
/// Extractors, responses, layers and cancellation stay as they are. Each request pays for one more
/// allocation and one more dynamic call.
///
/// ```rust
/// use axum::{Router, extract::State, routing::get};
/// use baukit_http::erased;
///
/// trait Notes: Clone + Send + Sync + 'static {
///     fn count(&self) -> impl Future<Output = usize> + Send;
/// }
///
/// async fn count<N: Notes>(State(notes): State<N>) -> String {
///     notes.count().await.to_string()
/// }
///
/// fn routes<N: Notes>(notes: N) -> Router {
///     Router::new()
///         .route("/notes/count", get(erased(count::<N>)))
///         .with_state(notes)
/// }
/// ```
pub fn erased<H, T, S>(handler: H) -> ErasedHandler<S>
where
    H: Handler<T, S>,
    T: 'static,
    S: Send + Sync + 'static,
{
    ErasedHandler(Arc::new(move |request: Request, state: S| {
        handler.clone().call(request, state)
    }))
}
