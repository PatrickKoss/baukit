use std::{
    borrow::Cow,
    convert::Infallible,
    future::Future,
    pin::Pin,
    task::{Context, Poll},
};

use axum::{
    extract::Request,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use baukit_telemetry::MetricLabel;
use tower::{Layer, Service};

use crate::classify_http_status;

/// Counter of webhook calls that came in, by `sender`, `status` and `outcome`.
pub const WEBHOOK_REQUESTS_TOTAL: &str = "webhook_requests_total";

const UNKNOWN_SENDER: &str = "unknown";
const NO_STATUS: &str = "none";
const SUCCESS: &str = "success";
const CANCELED: &str = "canceled";

/// Counts the calls of one webhook route in [`WEBHOOK_REQUESTS_TOTAL`] under a fixed `sender`.
///
/// Apply it to the route's method router with `route_layer`, so a call with another method does
/// not count: `post(handler).route_layer(baukit_http::count_webhooks("billing"))`. Take `sender`
/// from code or operator config, never from the request, and use the `<name>` of the route's
/// `[ingress.<name>]` entry in `data-inventory.toml`.
///
/// `outcome` follows the response status, in the words the sender's own egress metric would
/// use: `401` and `403` are `revoked`, so a bad signature is told apart from a `422` for an
/// unusable event, which is `permanent`. A call that ends before the route answers, because the
/// sender hung up, the request timed out or the handler panicked, is `canceled` without a status.
///
/// Anyone can call the route, so only `outcome="success"` shows that the sender itself called.
#[must_use]
pub fn count_webhooks(
    sender: impl Into<Cow<'static, str>>,
) -> WebhookCountLayer<impl Fn(&HeaderMap) -> Option<MetricLabel> + Clone> {
    let sender = MetricLabel::bounded(sender);
    metrics::describe_counter!(WEBHOOK_REQUESTS_TOTAL, "Webhook calls that came in");
    metrics::counter!(WEBHOOK_REQUESTS_TOTAL, "sender" => sender.as_label()).increment(0);
    count_webhooks_by(move |_: &HeaderMap| Some(sender.clone()))
}

/// Counts like [`count_webhooks`] for a route that several senders call.
///
/// `sender` returns the configured name that the headers claim, or `None` when no configured
/// sender has it. `None` counts as `unknown`. Never build the label from the header itself.
#[must_use]
pub fn count_webhooks_by<F>(sender: F) -> WebhookCountLayer<F>
where
    F: Fn(&HeaderMap) -> Option<MetricLabel> + Clone,
{
    metrics::describe_counter!(WEBHOOK_REQUESTS_TOTAL, "Webhook calls that came in");
    WebhookCountLayer { sender }
}

/// The layer returned by [`count_webhooks`] and [`count_webhooks_by`].
#[derive(Clone, Debug)]
pub struct WebhookCountLayer<F> {
    sender: F,
}

impl<S, F: Clone> Layer<S> for WebhookCountLayer<F> {
    type Service = WebhookCount<S, F>;

    fn layer(&self, inner: S) -> Self::Service {
        WebhookCount {
            inner,
            sender: self.sender.clone(),
        }
    }
}

/// The service produced by [`WebhookCountLayer`].
#[derive(Clone, Debug)]
pub struct WebhookCount<S, F> {
    inner: S,
    sender: F,
}

impl<S, F> Service<Request> for WebhookCount<S, F>
where
    S: Service<Request, Response = Response, Error = Infallible>,
    S::Future: Send + 'static,
    F: Fn(&HeaderMap) -> Option<MetricLabel>,
{
    type Response = Response;
    type Error = Infallible;
    type Future = Pin<Box<dyn Future<Output = Result<Response, Infallible>> + Send>>;

    fn poll_ready(&mut self, context: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        self.inner.poll_ready(context)
    }

    fn call(&mut self, request: Request) -> Self::Future {
        let sender = (self.sender)(request.headers());
        let mut call = Call {
            sender: sender.unwrap_or(MetricLabel::fixed(UNKNOWN_SENDER)),
            answer: None,
        };
        let response = self.inner.call(request);
        Box::pin(async move {
            let response = response.await?;
            call.answered(response.status());
            Ok(response)
        })
    }
}

/// Counts one call when it ends, also when its future is dropped.
struct Call {
    sender: MetricLabel,
    answer: Option<StatusCode>,
}

impl Call {
    const fn answered(&mut self, status: StatusCode) {
        self.answer = Some(status);
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        let status = self.answer.map_or(MetricLabel::fixed(NO_STATUS), |status| {
            MetricLabel::bounded(status.as_u16().to_string())
        });
        let outcome = MetricLabel::fixed(self.answer.map_or(CANCELED, outcome));
        metrics::counter!(
            WEBHOOK_REQUESTS_TOTAL,
            "sender" => self.sender.as_label(),
            "status" => status.as_label(),
            "outcome" => outcome.as_label()
        )
        .increment(1);
    }
}

fn outcome(status: StatusCode) -> &'static str {
    if status.is_success() {
        return SUCCESS;
    }
    classify_http_status(status, &HeaderMap::new(), &[]).outcome()
}
