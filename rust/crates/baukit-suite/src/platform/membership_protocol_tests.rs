//! Every MembershipCache step exports one `baukit.protocol` span event with
//! the role node and model states, never the organization or the subject.

use baukit_telemetry::testing::TraceCapture;
use tracing::Instrument as _;
use uuid::Uuid;

use super::{MembershipHubTrace, MembershipTrace, OrganizationRole};

const SUBJECT: &str = "subject-7";

fn event(node: &str, name: &str, otel: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut attributes = vec![
        ("protocol.event".to_owned(), name.to_owned()),
        ("protocol.model".to_owned(), "MembershipCache".to_owned()),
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
async fn replica_and_hub_steps_export_model_states_only() {
    let capture = TraceCapture::install();
    let (replica, hub) = (MembershipTrace::disabled(), MembershipHubTrace::disabled());
    let organization = Uuid::from_u128(9);
    async {
        replica
            .cached(organization, SUBJECT, OrganizationRole::Admin)
            .await;
        replica
            .read_started(organization, SUBJECT, Some(OrganizationRole::Billing), None)
            .await;
        replica.read_finished(organization, SUBJECT, None).await;
        hub.removed(organization, SUBJECT).await;
        hub.role_changed(organization, SUBJECT).await;
        replica
            .delivered("event-1", organization, SUBJECT, None)
            .await;
    }
    .instrument(tracing::info_span!("membership"))
    .await;

    let events = capture.protocol_events();
    assert_eq!(
        events,
        [
            event("replica", "CachedRequest", &[("role", "member")]),
            event(
                "replica",
                "StartRead",
                &[("member", "true"), ("role", "billing")]
            ),
            event("replica", "FinishRead", &[("role", "none")]),
            event("hub", "Remove", &[]),
            event("hub", "ChangeRole", &[]),
            event("replica", "DeliverEvent", &[]),
        ]
    );
    let organization = organization.to_string();
    assert!(
        events
            .iter()
            .flatten()
            .all(|(_, value)| !value.contains(SUBJECT) && !value.contains(&organization))
    );
}
