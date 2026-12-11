//! Keeps `baukit-trace` protocol events out of the logs while the
//! OpenTelemetry layer still turns them into span events.

use tracing::Metadata;

/// The `tracing` target of `baukit-trace` protocol events.
pub const PROTOCOL_TARGET: &str = "baukit::protocol";

const PROTOCOL_DIRECTIVE: &str = "baukit::protocol=info";

/// The per-layer filter of every log layer: drops protocol events.
pub(crate) fn is_log_event(metadata: &Metadata<'_>) -> bool {
    metadata.target() != PROTOCOL_TARGET
}

/// Appends `baukit::protocol=info` unless the directives name the target
/// themselves, so a global level such as `warn` keeps the span events.
pub(crate) fn with_protocol_directive(directives: &str) -> String {
    let names_protocol = directives
        .split(',')
        .any(|directive| directive.trim_start().starts_with(PROTOCOL_TARGET));
    if names_protocol {
        directives.to_owned()
    } else {
        format!("{directives},{PROTOCOL_DIRECTIVE}")
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use tracing::{Event, Subscriber};
    use tracing_subscriber::{
        Layer, Registry,
        layer::{Context, SubscriberExt as _},
    };

    use super::*;

    #[derive(Clone, Default)]
    struct CountEvents(Arc<AtomicUsize>);

    impl<S: Subscriber> Layer<S> for CountEvents {
        fn on_event(&self, _event: &Event<'_>, _context: Context<'_, S>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn protocol_events_seen(explicit: Option<&str>, env: Option<&str>) -> usize {
        let counter = CountEvents::default();
        let filter = crate::resolve_filter(explicit.map(str::to_owned), env.map(str::to_owned));
        let subscriber = Registry::default().with(filter).with(counter.clone());
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(target: "baukit::protocol", "step");
        });
        counter.0.load(Ordering::SeqCst)
    }

    #[test]
    fn a_higher_global_level_keeps_protocol_events() {
        assert_eq!(protocol_events_seen(None, Some("warn")), 1);
        assert_eq!(protocol_events_seen(Some("error"), None), 1);
    }

    #[test]
    fn an_explicit_protocol_directive_wins() {
        assert_eq!(
            protocol_events_seen(None, Some("info,baukit::protocol=off")),
            0
        );
        assert_eq!(protocol_events_seen(Some("baukit::protocol=off"), None), 0);
    }

    #[test]
    fn the_protocol_directive_is_added_unless_named() {
        assert_eq!(
            with_protocol_directive("warn"),
            "warn,baukit::protocol=info"
        );
        assert_eq!(
            with_protocol_directive("info, baukit::protocol=off"),
            "info, baukit::protocol=off"
        );
    }
}
