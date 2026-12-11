//! Every SuiteLink step exports one `baukit.protocol` span event with the role
//! node and outcome flags, never the request hash or the link id.

use baukit_telemetry::testing::TraceCapture;
use tracing::Instrument as _;
use uuid::Uuid;

use super::SuiteLinkTrace;

fn event(node: &str, name: &str, otel: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut attributes = vec![
        ("protocol.event".to_owned(), name.to_owned()),
        ("protocol.model".to_owned(), "SuiteLink".to_owned()),
        ("protocol.node".to_owned(), node.to_owned()),
    ];
    attributes.extend(
        otel.iter()
            .map(|(key, value)| (format!("protocol.{key}"), (*value).to_owned())),
    );
    attributes.sort();
    attributes
}

#[tokio::test]
async fn link_steps_export_outcome_flags_only() {
    let capture = TraceCapture::install();
    let trace = SuiteLinkTrace::disabled();
    let (hash, link) = ([0xab; 32], Uuid::from_u128(5));
    async {
        trace.started(trace.step(), &hash).await;
        trace.authorized(trace.step(), &hash).await;
        let completer = trace.prepared(trace.step(), &hash, link).await;
        trace.exchanged(trace.step(), link, true).await;
        trace.persisted(trace.step(), &completer, link).await;
        trace.returned(trace.step(), &hash, link).await;
    }
    .instrument(tracing::info_span!("link"))
    .await;

    let events = capture.protocol_events();
    assert_eq!(
        events,
        [
            event("initiator", "Start", &[]),
            event("authorizer", "Authorize", &[]),
            event("initiator", "CompletePrepare", &[("returned", "false")]),
            event("authorizer", "ExchangeAtA", &[("ok", "true")]),
            event("initiator", "Persist", &[]),
            event("initiator", "CompletePrepare", &[("returned", "true")]),
        ]
    );
    let link = link.to_string();
    assert!(
        events
            .iter()
            .flatten()
            .all(|(_, value)| !value.contains("abab") && !value.contains(&link))
    );
}
