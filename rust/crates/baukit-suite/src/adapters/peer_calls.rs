use axum::{Router, extract::DefaultBodyLimit, http::HeaderMap, routing::post};
use baukit_http::{WebhookCountLayer, count_webhooks_by};
use baukit_telemetry::MetricLabel;

use super::http::{SuiteHttpState, inbound};
use crate::{domain::SUITE_MAX_BODY_BYTES, services::SuiteApi};

/// Signed inbound events, limited per link and source by the ingest service.
pub fn inbound_router<A: SuiteApi>(state: SuiteHttpState<A>) -> Router {
    let route = post(inbound::<A>).route_layer(count_peer_calls(&state));
    Router::new()
        .route("/suite/inbound/{linkId}", route)
        .layer(DefaultBodyLimit::max(SUITE_MAX_BODY_BYTES))
        .with_state(state)
}

/// Counts signed peer calls under the registered peer that `x-suite-source` names.
pub(super) fn count_peer_calls<A: SuiteApi>(
    state: &SuiteHttpState<A>,
) -> WebhookCountLayer<impl Fn(&HeaderMap) -> Option<MetricLabel> + Clone + use<A>> {
    let state = state.clone();
    count_webhooks_by(move |headers| {
        let source = headers.get("x-suite-source")?.to_str().ok()?;
        let peer = state.api.registered_peer(source)?;
        Some(MetricLabel::bounded(peer.to_owned()))
    })
}
