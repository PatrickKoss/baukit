use std::sync::OnceLock;

use tracing::{
    Dispatch,
    subscriber::{DefaultGuard, NoSubscriber},
};

/// Sets `subscriber` as this thread's default until the guard drops, safe under parallel tests.
///
/// With one registered dispatcher, tracing-core caches a callsite's interest from the first thread
/// that hits it; a permanent second dispatcher makes it combine interest across dispatchers.
pub(crate) fn capture_default(subscriber: impl Into<Dispatch>) -> DefaultGuard {
    static SECOND_DISPATCHER: OnceLock<Dispatch> = OnceLock::new();
    SECOND_DISPATCHER.get_or_init(|| Dispatch::new(NoSubscriber::default()));
    tracing::dispatcher::set_default(&subscriber.into())
}

#[cfg(test)]
pub(crate) fn with_capture<T>(subscriber: impl Into<Dispatch>, f: impl FnOnce() -> T) -> T {
    let _guard = capture_default(subscriber);
    f()
}
