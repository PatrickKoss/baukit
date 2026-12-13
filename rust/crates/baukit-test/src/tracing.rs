use std::sync::{Once, OnceLock};

use tracing::{
    Dispatch,
    subscriber::{DefaultGuard, NoSubscriber},
};
use tracing_subscriber::EnvFilter;

static INIT: Once = Once::new();
static SECOND_DISPATCHER: OnceLock<Dispatch> = OnceLock::new();

/// Sets `subscriber` as this thread's default until the guard drops, safe under parallel tests.
///
/// With one registered dispatcher, tracing-core caches a callsite's interest from the first thread
/// that hits it; a permanent second dispatcher makes it combine interest across dispatchers.
pub fn capture_default(subscriber: impl Into<Dispatch>) -> DefaultGuard {
    tracing::dispatcher::set_default(&capture_dispatch(subscriber))
}

/// Returns a dispatcher for `subscriber` that is as safe under parallel tests as [`capture_default`].
pub(crate) fn capture_dispatch(subscriber: impl Into<Dispatch>) -> Dispatch {
    SECOND_DISPATCHER.get_or_init(|| Dispatch::new(NoSubscriber::default()));
    subscriber.into()
}

/// Runs `f` with `subscriber` as this thread's default, like [`capture_default`].
pub fn with_capture<T>(subscriber: impl Into<Dispatch>, f: impl FnOnce() -> T) -> T {
    let _guard = capture_default(subscriber);
    f()
}

/// Installs a compact, environment-filtered tracing subscriber for tests.
///
/// The first call attempts process-wide installation. Later calls are no-ops,
/// including when tests call this concurrently. If another subscriber was
/// installed first, this helper leaves it in place. No OpenTelemetry exporter
/// is configured. Like every global tracing subscriber, it cannot be reset;
/// tests that initialize full `baukit-telemetry` should instead consolidate all
/// telemetry assertions into one process-wide contract test.
pub fn init_test_tracing() {
    INIT.call_once(|| {
        let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
        let _already_installed = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_test_writer()
            .compact()
            .try_init();
    });
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use super::{init_test_tracing, with_capture};

    struct Counter(Arc<AtomicUsize>);

    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Counter {
        fn on_event(&self, _: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn emit() {
        tracing::info!("captured event");
    }

    #[test]
    fn capture_sees_callsite_first_hit_without_subscriber() {
        std::thread::spawn(emit).join().ok();
        let count = Arc::new(AtomicUsize::new(0));
        let subscriber = tracing_subscriber::layer::SubscriberExt::with(
            tracing_subscriber::Registry::default(),
            Counter(Arc::clone(&count)),
        );
        with_capture(subscriber, emit);
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn tracing_init_is_idempotent() {
        init_test_tracing();
        init_test_tracing();
    }
}
