//! W3C trace context and request id carried across async boundaries.
//!
//! A request that enqueues a job, emits an event, or calls a provider hands its
//! trace context to the next process. [`TraceContext::capture`] reads the
//! current span through the global propagator, which [`crate::TelemetryBuilder`]
//! sets to W3C Trace Context. Without that propagator nothing is captured.

use std::{collections::HashMap, future::Future};

use opentelemetry::{
    Context, global,
    trace::{SpanContext, TraceContextExt as _},
};
use serde::{Deserialize, Serialize};
use tracing_opentelemetry::OpenTelemetrySpanExt as _;

/// W3C `traceparent` header and field name.
pub const TRACEPARENT: &str = "traceparent";
/// W3C `tracestate` header and field name.
pub const TRACESTATE: &str = "tracestate";

tokio::task_local! {
    static REQUEST_ID: String;
}

/// Runs `future` with `request_id` as the current request id.
///
/// The returned future holds `future` once, so wrapping a large future does not
/// double its size.
pub fn scope_request_id<F: Future>(
    request_id: String,
    future: F,
) -> impl Future<Output = F::Output> {
    REQUEST_ID.scope(request_id, future)
}

/// Returns the request id scoped by [`scope_request_id`], if any.
#[must_use]
pub fn current_request_id() -> Option<String> {
    REQUEST_ID.try_with(String::clone).ok()
}

/// Trace context and request id stored with work that runs later.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct TraceContext {
    /// W3C `traceparent` of the span that created the work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub traceparent: Option<String>,
    /// W3C `tracestate` of that span, when it carries vendor entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracestate: Option<String>,
    /// Request id of the HTTP request that created the work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

impl TraceContext {
    /// Captures the current span's context and the scoped request id.
    #[must_use]
    pub fn capture() -> Self {
        Self {
            request_id: current_request_id(),
            ..Self::from_context(&tracing::Span::current().context())
        }
    }

    /// Serializes `context` through the global propagator.
    #[must_use]
    pub fn from_context(context: &Context) -> Self {
        let mut carrier = HashMap::new();
        global::get_text_map_propagator(|propagator| {
            propagator.inject_context(context, &mut carrier);
        });
        Self {
            traceparent: carrier.remove(TRACEPARENT),
            tracestate: carrier.remove(TRACESTATE).filter(|state| !state.is_empty()),
            request_id: None,
        }
    }

    /// Whether nothing was captured.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.traceparent.is_none() && self.tracestate.is_none() && self.request_id.is_none()
    }

    /// The remote span context named by `traceparent`, when it is valid.
    #[must_use]
    pub fn span_context(&self) -> Option<SpanContext> {
        let traceparent = self.traceparent.as_ref()?;
        let mut carrier = HashMap::from([(TRACEPARENT.to_owned(), traceparent.clone())]);
        if let Some(state) = &self.tracestate {
            carrier.insert(TRACESTATE.to_owned(), state.clone());
        }
        let context = global::get_text_map_propagator(|propagator| propagator.extract(&carrier));
        let span_context = context.span().span_context().clone();
        span_context.is_valid().then_some(span_context)
    }

    /// Adds a span link from `span` to the captured context.
    ///
    /// Returns whether a link was added.
    pub fn link(&self, span: &tracing::Span) -> bool {
        let Some(span_context) = self.span_context() else {
            return false;
        };
        span.add_link(span_context);
        true
    }
}

/// The `traceparent` and `tracestate` headers for the current span.
#[must_use]
pub fn current_trace_headers() -> Vec<(&'static str, String)> {
    let context = TraceContext::from_context(&tracing::Span::current().context());
    [
        (TRACEPARENT, context.traceparent),
        (TRACESTATE, context.tracestate),
    ]
    .into_iter()
    .filter_map(|(name, value)| value.map(|value| (name, value)))
    .collect()
}

#[cfg(test)]
mod tests {
    use opentelemetry::trace::{TraceFlags, TraceId, TraceState};
    use opentelemetry_sdk::propagation::TraceContextPropagator;

    use super::*;

    const PARENT: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

    fn with_propagator() {
        global::set_text_map_propagator(TraceContextPropagator::new());
    }

    #[test]
    fn empty_context_captures_nothing() {
        with_propagator();
        let captured = TraceContext::from_context(&Context::new());
        assert!(captured.is_empty());
        assert_eq!(captured.span_context(), None);
    }

    #[test]
    fn traceparent_round_trips_through_the_propagator() {
        with_propagator();
        let stored = TraceContext {
            traceparent: Some(PARENT.to_owned()),
            tracestate: Some("baukit=1".to_owned()),
            request_id: None,
        };
        let span_context = stored.span_context();
        let Some(span_context) = span_context else {
            panic!("a valid traceparent yields a span context");
        };
        assert_eq!(
            span_context.trace_id(),
            TraceId::from_hex("4bf92f3577b34da6a3ce929d0e0e4736").unwrap_or(TraceId::INVALID)
        );
        assert_eq!(span_context.trace_flags(), TraceFlags::SAMPLED);
        assert_eq!(span_context.trace_state().header(), "baukit=1");
        let context = Context::new().with_remote_span_context(span_context);
        let again = TraceContext::from_context(&context);
        assert_eq!(again.traceparent.as_deref(), Some(PARENT));
        assert_eq!(again.tracestate.as_deref(), Some("baukit=1"));
    }

    #[test]
    fn invalid_traceparent_yields_no_span_context() {
        with_propagator();
        let stored = TraceContext {
            traceparent: Some("00-00000000000000000000000000000000-00f067aa0ba902b7-01".to_owned()),
            ..TraceContext::default()
        };
        assert_eq!(stored.span_context(), None);
        assert!(!stored.link(&tracing::Span::none()));
    }

    #[test]
    fn empty_tracestate_is_not_stored() {
        with_propagator();
        let span_context = SpanContext::new(
            TraceId::from(1_u128),
            opentelemetry::trace::SpanId::from(2_u64),
            TraceFlags::SAMPLED,
            true,
            TraceState::default(),
        );
        let captured =
            TraceContext::from_context(&Context::new().with_remote_span_context(span_context));
        assert!(captured.traceparent.is_some());
        assert_eq!(captured.tracestate, None);
    }

    #[test]
    fn serialization_omits_unset_fields() {
        let json = serde_json::to_value(TraceContext {
            request_id: Some("req-1".to_owned()),
            ..TraceContext::default()
        })
        .unwrap_or_default();
        assert_eq!(json, serde_json::json!({"request_id": "req-1"}));
    }

    #[tokio::test]
    async fn request_id_is_visible_only_inside_its_scope() {
        assert_eq!(current_request_id(), None);
        let inside = scope_request_id("req-7".to_owned(), async { current_request_id() }).await;
        assert_eq!(inside.as_deref(), Some("req-7"));
        assert_eq!(current_request_id(), None);
    }
}
