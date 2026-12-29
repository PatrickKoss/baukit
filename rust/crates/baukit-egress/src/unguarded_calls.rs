use std::borrow::Cow;

use baukit_http::RetryClass;
use baukit_telemetry::MetricLabel;

use crate::{
    host_allowlist::normalize,
    metrics::{
        CANCELED, Destination, SUCCESS, record_destination_info, record_outcome,
        register_request_families,
    },
    named_hosts::USER_CHOSEN,
};

/// Counts the calls of a library that opens its own connections, such as an SMTP client.
///
/// Use [`GuardedClient`](crate::GuardedClient) for HTTP and
/// [`GuardedConnector`](crate::GuardedConnector) when the library accepts a stream. This type is
/// for the libraries that accept neither. It checks no address and sets no timeout. It only puts
/// the calls into [`EGRESS_REQUESTS_TOTAL`](crate::EGRESS_REQUESTS_TOTAL) and the host into
/// [`EGRESS_DESTINATION_INFO`](crate::EGRESS_DESTINATION_INFO), where dashboards and alerts
/// already look.
///
/// Create one per destination in the adapter that owns the library and keep it there. Cloning
/// keeps the name.
#[derive(Clone, Debug)]
pub struct UnguardedCalls {
    destination: Destination,
}

impl UnguardedCalls {
    /// Registers `destination` at zero calls.
    ///
    /// `destination` is the fixed name of the `[egress.<name>]` entry in `data-inventory.toml`.
    /// `host` is the server's host from operator config, without a port. Pass `None` when a user
    /// chose it, and the gauge says `user-chosen`.
    #[must_use]
    pub fn new(destination: impl Into<Cow<'static, str>>, host: Option<&str>) -> Self {
        let destination = MetricLabel::bounded(destination);
        let host = host.map_or(MetricLabel::fixed(USER_CHOSEN), |host| {
            MetricLabel::bounded(normalize(host.trim_matches(['[', ']'])))
        });
        register_request_families(&destination);
        record_destination_info(&destination, &host);
        Self { destination }
    }

    /// Awaits `call` and counts it once, with `status="none"`.
    ///
    /// `classify` turns the library's error into the class whose
    /// [`RetryClass::outcome`] is the label. A call dropped before it ends counts as
    /// `canceled`, so a timeout around this future counts as `canceled` too. Put the timeout
    /// into `call` and return an error for it to count as `timeout`.
    ///
    /// # Errors
    ///
    /// The error of `call`, unchanged.
    pub async fn count<T, E>(
        &self,
        call: impl Future<Output = Result<T, E>>,
        classify: impl FnOnce(&E) -> RetryClass,
    ) -> Result<T, E> {
        let mut counted = Call {
            destination: &self.destination,
            outcome: CANCELED,
        };
        let result = call.await;
        counted.outcome = match &result {
            Ok(_) => SUCCESS,
            Err(error) => classify(error).outcome(),
        };
        result
    }
}

/// Counts one call when it ends, also when its future is dropped.
struct Call<'a> {
    destination: &'a Destination,
    outcome: &'static str,
}

impl Drop for Call<'_> {
    fn drop(&mut self) {
        record_outcome(self.destination, None, self.outcome);
    }
}
