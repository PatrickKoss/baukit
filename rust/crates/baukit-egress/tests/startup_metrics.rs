#![cfg(test)]
//! The request families are in a scrape before the first outbound request.

use baukit_egress::{
    EGRESS_REQUEST_DURATION_SECONDS, EGRESS_REQUESTS_TOTAL, EgressOptions, GuardedClient,
};
use metrics_exporter_prometheus::PrometheusBuilder;

#[test]
fn request_families_render_after_construction_without_a_request() {
    let recorder = PrometheusBuilder::new().build_recorder();
    let handle = recorder.handle();

    metrics::with_local_recorder(&recorder, || {
        GuardedClient::new("hub", EgressOptions::default()).expect("client builds")
    });

    let scrape = handle.render();
    for family in [EGRESS_REQUESTS_TOTAL, EGRESS_REQUEST_DURATION_SECONDS] {
        assert!(
            scrape.contains(&format!("# TYPE {family} ")),
            "{family} missing from:\n{scrape}"
        );
    }
    assert!(scrape.contains(r#"egress_requests_total{destination="hub"} 0"#));
    assert!(!scrape.contains("outcome="));
    assert!(!scrape.contains("status="));
}
