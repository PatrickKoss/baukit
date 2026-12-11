//! The always-on half of `trace_event!`: a `tracing` event on the current span.
//!
//! An OpenTelemetry layer turns the event into a span event, and drops it with
//! the span when the sampler did not sample the trace. The event carries only
//! the model, the node, the event name and the `otel` fields of the call.

#[doc(hidden)]
pub use tracing as __tracing;

/// The `tracing` target of every protocol event.
pub const PROTOCOL_TARGET: &str = "baukit::protocol";

/// The `tracing` event name of every protocol event, which OpenTelemetry uses
/// as the span event name.
pub const PROTOCOL_EVENT_NAME: &str = "baukit.protocol";

/// Returns whether a span is current, so a protocol event has a span to join.
#[doc(hidden)]
#[must_use]
pub fn __in_span() -> bool {
    !tracing::Span::current().is_none()
}

/// Emits one protocol event on the current span.
///
/// Only `model`, `node`, `event` and the `otel` fields reach the event. Each
/// `otel` value must implement `tracing::Value`. Nothing is evaluated outside
/// a span or when no subscriber listens on [`PROTOCOL_TARGET`].
#[doc(hidden)]
#[macro_export]
macro_rules! __protocol_event {
    ($model:expr, $node:expr, $event:expr, { $($ok:ident : $ov:expr),* $(,)? }) => {
        if $crate::protocol::__in_span() {
            $crate::protocol::__tracing::event!(
                name: "baukit.protocol",
                target: "baukit::protocol",
                $crate::protocol::__tracing::Level::INFO,
                protocol.model = %$model,
                protocol.node = %$node,
                protocol.event = %$event,
                $(protocol.$ok = $ov,)*
            );
        }
    };
}

/// Emits one protocol event on the current span, without a sink.
///
/// For emitters whose `trace-validation` lines are built elsewhere: the
/// production half of a step that `trace_event!` would otherwise split.
/// Call it once per model step, in code that every build compiles, and keep
/// `trace_event!` out of the same step so the event is not emitted twice.
///
/// ```ignore
/// protocol_event!("JobLease", "worker", "Claim", { attempt: attempt });
/// ```
#[macro_export]
macro_rules! protocol_event {
    ($model:expr, $node:expr, $event:expr $(, { $($ok:ident : $ov:expr),* $(,)? })? $(,)?) => {
        $crate::__protocol_event!($model, $node, $event, { $($($ok: $ov),*)? })
    };
}
