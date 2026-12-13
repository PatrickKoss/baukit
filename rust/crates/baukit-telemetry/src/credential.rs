use baukit_core::clock::Timestamp;

use crate::MetricLabel;

const ISSUED_METRIC: &str = "credential_issued_timestamp_seconds";
const EXPIRY_METRIC: &str = "credential_expiry_timestamp_seconds";

/// Reports from when until when a loaded certificate or token is valid.
///
/// The adapter that parses the credential calls this each time it starts to use a new one, for
/// example with `notBefore` and `notAfter` of a certificate or `iat` and `exp` of a token.
/// `credential` is the name of its file or setting, never the value.
///
/// An alert fires when little of the lifetime is left. So report only a credential that the
/// process renews while it is idle. One that is read per request would look expired after a
/// quiet period.
pub fn record_credential_lifetime(
    credential: &MetricLabel,
    issued_at: Timestamp,
    expires_at: Timestamp,
) {
    metrics::describe_gauge!(
        ISSUED_METRIC,
        metrics::Unit::Seconds,
        "Unix time from which the loaded credential is valid"
    );
    metrics::describe_gauge!(
        EXPIRY_METRIC,
        metrics::Unit::Seconds,
        "Unix time at which the loaded credential expires"
    );
    metrics::gauge!(ISSUED_METRIC, "credential" => credential.as_label())
        .set(issued_at.as_duration().as_secs_f64());
    metrics::gauge!(EXPIRY_METRIC, "credential" => credential.as_label())
        .set(expires_at.as_duration().as_secs_f64());
}

#[cfg(test)]
mod tests {
    use metrics_exporter_prometheus::PrometheusBuilder;

    use super::*;

    #[test]
    fn a_renewed_credential_replaces_the_reported_lifetime() {
        let recorder = PrometheusBuilder::new().build_recorder();
        let credential = MetricLabel::fixed("DATABASE_CLIENT_CERTIFICATE");
        let at = |second| Timestamp::from_second(second).expect("timestamp");
        metrics::with_local_recorder(&recorder, || {
            record_credential_lifetime(&credential, at(1_000), at(2_000));
            record_credential_lifetime(&credential, at(1_900), at(2_900));
        });
        let text = recorder.handle().render();
        for line in [
            r#"credential_issued_timestamp_seconds{credential="DATABASE_CLIENT_CERTIFICATE"} 1900"#,
            r#"credential_expiry_timestamp_seconds{credential="DATABASE_CLIENT_CERTIFICATE"} 2900"#,
        ] {
            assert!(text.lines().any(|found| found == line), "{text}");
        }
    }
}
