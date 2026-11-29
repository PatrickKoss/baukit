//! Expo push adapter implementing the ticket then receipt protocol.

use std::collections::{BTreeMap, HashMap};

use axum::http::{HeaderMap, HeaderValue, header};
use baukit_egress::{AddressPolicy, AllowedEndpoint, EgressOptions, GuardedClient};
use serde::{Deserialize, Serialize};

use crate::{
    DeviceToken, MAX_RECEIPT_BATCH_SIZE, PushDeliveryStatus, PushError, PushFuture, PushMessage,
    PushOptions, PushOptionsError, PushOutcome, PushReceipt, PushReceiptFuture, PushReceiptSource,
    PushRejection, PushSendError, PushSender, PushTicketId,
};

const OK_STATUS: &str = "ok";

/// Expo push adapter.
///
/// Expo answers `/push/send` with one *ticket* per notification. A ticket only
/// says Expo accepted the notification; delivery is confirmed later through
/// `/push/getReceipts`. This adapter runs both phases per batch, so one
/// [`PushSender::send`] call returns settled outcomes wherever Expo has them and
/// [`PushDeliveryStatus::Accepted`] for the receipts that are not ready yet.
/// As a [`PushReceiptSource`] it reads those receipts later, up to
/// [`MAX_RECEIPT_BATCH_SIZE`] IDs per request.
///
/// Requests go through a [`GuardedClient`] that reaches only the scheme, host
/// and port of the configured endpoint. Cloning is cheap and shares its
/// connection pool.
#[derive(Clone)]
pub struct ExpoPushSender {
    client: GuardedClient,
    options: PushOptions,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ExpoMessage<'a> {
    to: &'a str,
    title: &'a str,
    body: &'a str,
    sound: &'static str,
    data: &'a BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    channel_id: Option<&'a str>,
}

#[derive(Deserialize)]
struct ExpoTicketResponse {
    data: Option<Vec<ExpoTicket>>,
}

#[derive(Deserialize)]
struct ExpoTicket {
    status: String,
    id: Option<String>,
    details: Option<ExpoErrorDetails>,
}

#[derive(Deserialize)]
struct ExpoReceiptResponse {
    data: Option<HashMap<String, ExpoReceipt>>,
}

#[derive(Deserialize)]
struct ExpoReceipt {
    status: String,
    details: Option<ExpoErrorDetails>,
}

#[derive(Deserialize)]
struct ExpoErrorDetails {
    error: Option<String>,
}

impl std::fmt::Debug for ExpoPushSender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExpoPushSender")
            .field("batch_size", &self.options.batch_size())
            .field("request_timeout", &self.options.request_timeout())
            .finish_non_exhaustive()
    }
}

impl ExpoPushSender {
    /// Builds a sender against the public Expo API with default options.
    ///
    /// # Errors
    ///
    /// The errors of [`Self::with_options`].
    pub fn new() -> Result<Self, PushOptionsError> {
        Self::with_options(PushOptions::default())
    }

    /// Builds a sender from validated options.
    ///
    /// # Errors
    ///
    /// [`PushOptionsError::InvalidEndpoint`] when the endpoint has no host or port, or the
    /// egress client for it cannot be built.
    pub fn with_options(options: PushOptions) -> Result<Self, PushOptionsError> {
        let client = endpoint_client(&options)?;
        crate::metrics::describe();
        Ok(Self { client, options })
    }

    /// Sends ticket requests and immediate or deferred receipt requests through `client`.
    ///
    /// Replaces the default client, which reaches only the configured endpoint.
    /// The client's policy, timeouts and response limits apply. Configure its
    /// request timeout explicitly if it should match [`PushOptions::request_timeout`].
    #[must_use]
    pub fn with_guarded_client(mut self, client: GuardedClient) -> Self {
        self.client = client;
        self
    }

    /// Returns the options this sender was built from.
    #[must_use]
    pub const fn options(&self) -> &PushOptions {
        &self.options
    }

    async fn send_chunk(&self, messages: &[PushMessage]) -> Result<Vec<PushOutcome>, PushError> {
        let payload = messages.iter().map(expo_message).collect::<Vec<_>>();
        let response: ExpoTicketResponse = self.post(self.options.endpoint(), &payload).await?;
        let tokens = messages
            .iter()
            .map(|message| message.token.clone())
            .collect::<Vec<_>>();
        let (mut outcomes, pending) = classify_tickets(&tokens, response)?;
        if pending.is_empty() {
            return Ok(outcomes);
        }

        let ids = pending.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>();
        // Accepted tickets must survive a failed immediate receipt request.
        // The durable receipt job settles them without sending again.
        let mut receipts = self.fetch_receipts(&ids).await.unwrap_or_else(|error| {
            tracing::debug!(
                target: "baukit_push",
                retryable = error.is_retryable(),
                "immediate receipt fetch failed; tickets stay accepted"
            );
            HashMap::new()
        });
        outcomes.extend(pending.into_iter().map(|(id, token)| {
            let status = match receipts.remove(&id) {
                Some(receipt) => receipt.into(),
                // Expo has not settled this notification yet. Callers must
                // not resend on it; a deferred receipt poll reports the final
                // state.
                None => PushDeliveryStatus::Accepted(id),
            };
            PushOutcome { token, status }
        }));
        Ok(outcomes)
    }

    async fn fetch_receipts(
        &self,
        ids: &[PushTicketId],
    ) -> Result<HashMap<PushTicketId, PushReceipt>, PushError> {
        let mut settled = HashMap::new();
        for chunk in ids.chunks(MAX_RECEIPT_BATCH_SIZE) {
            let request = chunk.iter().map(PushTicketId::as_str).collect::<Vec<_>>();
            let response: ExpoReceiptResponse = self
                .post(
                    self.options.receipts_endpoint(),
                    &serde_json::json!({ "ids": request }),
                )
                .await?;
            let mut receipts = response.data.unwrap_or_default();
            settled.extend(chunk.iter().filter_map(|id| {
                receipts
                    .remove(id.as_str())
                    .map(|receipt| (id.clone(), push_receipt(&receipt)))
            }));
        }
        Ok(settled)
    }

    async fn post<T: serde::de::DeserializeOwned>(
        &self,
        endpoint: &str,
        payload: &impl Serialize,
    ) -> Result<T, PushError> {
        let url = endpoint
            .parse()
            .map_err(|_| PushError::InvalidResponse("invalid endpoint".into()))?;
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        if let Some(token) = self.options.access_token() {
            let mut authorization: HeaderValue = format!("Bearer {token}")
                .parse()
                .map_err(|_| PushError::InvalidResponse("invalid credential".into()))?;
            authorization.set_sensitive(true);
            headers.insert(header::AUTHORIZATION, authorization);
        }
        let body = serde_json::to_vec(payload)
            .map_err(|_| PushError::InvalidResponse("invalid request".into()))?;
        let response = self
            .client
            .execute(
                baukit_egress::EgressRequest::post(url)
                    .with_headers(headers)
                    .with_body(body),
            )
            .await
            .map_err(|error| push_error(&error))?;
        serde_json::from_slice(response.body())
            .map_err(|_| PushError::InvalidResponse("invalid response".into()))
    }
}

fn push_error(error: &baukit_egress::EgressError) -> PushError {
    let class = error.retry_class();
    match (error, class.retry_after()) {
        (
            baukit_egress::EgressError::CircuitOpen { .. } | baukit_egress::EgressError::Saturated,
            Some(retry_after),
        ) => PushError::Refused { retry_after },
        _ => PushError::Transport { class },
    }
}

fn endpoint_client(options: &PushOptions) -> Result<GuardedClient, PushOptionsError> {
    let invalid =
        || PushOptionsError::InvalidEndpoint("endpoint cannot form an egress allowance".to_owned());
    let url = url::Url::parse(options.endpoint()).map_err(|_| invalid())?;
    let host = url.host_str().ok_or_else(invalid)?;
    let port = url.port_or_known_default().ok_or_else(invalid)?;
    let endpoint =
        AllowedEndpoint::new(host, port, url.scheme() == "http").map_err(|_| invalid())?;
    let egress = EgressOptions::default()
        .with_policy(AddressPolicy::OnlyEndpoint(endpoint))
        .with_request_timeout(options.request_timeout())
        .map_err(|_| invalid())?;
    GuardedClient::new("expo", egress).map_err(|_| invalid())
}

/// Accepted tickets still waiting for a receipt, paired with their device tokens.
pub type PendingTickets = Vec<(PushTicketId, DeviceToken)>;

/// Parses an Expo ticket response body for `tokens`, in send order.
///
/// # Errors
///
/// [`PushError::InvalidResponse`] when the body is not a ticket response, has no data, has a
/// different ticket count than `tokens`, or accepts a ticket without a valid id.
pub fn parse_tickets(
    tokens: &[DeviceToken],
    body: &[u8],
) -> Result<(Vec<PushOutcome>, PendingTickets), PushError> {
    let response = serde_json::from_slice(body)
        .map_err(|error| PushError::InvalidResponse(error.to_string()))?;
    classify_tickets(tokens, response)
}

fn classify_tickets(
    tokens: &[DeviceToken],
    response: ExpoTicketResponse,
) -> Result<(Vec<PushOutcome>, PendingTickets), PushError> {
    let tickets = response
        .data
        .ok_or_else(|| PushError::InvalidResponse("ticket response has no data".to_owned()))?;
    if tickets.len() != tokens.len() {
        return Err(PushError::InvalidResponse(format!(
            "expected {} tickets, got {}",
            tokens.len(),
            tickets.len()
        )));
    }
    let mut outcomes = Vec::with_capacity(tokens.len());
    let mut pending = Vec::new();
    for (token, ticket) in tokens.iter().zip(tickets) {
        match rejection(ticket.details.as_ref()) {
            Some(rejection) => outcomes.push(PushOutcome {
                token: token.clone(),
                status: PushDeliveryStatus::Rejected(rejection),
            }),
            None if ticket.status == OK_STATUS => {
                pending.push((ticket_id(ticket.id)?, token.clone()));
            }
            None => outcomes.push(PushOutcome {
                token: token.clone(),
                status: PushDeliveryStatus::Rejected(PushRejection::ProviderError),
            }),
        }
    }
    Ok((outcomes, pending))
}

fn ticket_id(id: Option<String>) -> Result<PushTicketId, PushError> {
    id.ok_or_else(|| PushError::InvalidResponse("accepted ticket has no id".to_owned()))
        .and_then(|id| {
            PushTicketId::new(id).map_err(|error| PushError::InvalidResponse(error.to_string()))
        })
}

fn push_receipt(receipt: &ExpoReceipt) -> PushReceipt {
    match rejection(receipt.details.as_ref()) {
        Some(rejection) => PushReceipt::Rejected(rejection),
        None if receipt.status == OK_STATUS => PushReceipt::Delivered,
        None => PushReceipt::Rejected(PushRejection::ProviderError),
    }
}

fn expo_message(message: &PushMessage) -> ExpoMessage<'_> {
    ExpoMessage {
        to: message.token.expose(),
        title: &message.title,
        body: &message.body,
        sound: "default",
        data: &message.data,
        channel_id: message.channel_id.as_deref(),
    }
}

fn rejection(details: Option<&ExpoErrorDetails>) -> Option<PushRejection> {
    details
        .and_then(|details| details.error.as_deref())
        .map(PushRejection::from_code)
}

impl PushSender for ExpoPushSender {
    fn send<'a>(&'a self, batch: Vec<PushMessage>) -> PushFuture<'a> {
        Box::pin(async move {
            let batch_size = self.options.batch_size();
            let mut outcomes = Vec::with_capacity(batch.len());
            for (index, chunk) in batch.chunks(batch_size).enumerate() {
                match self.send_chunk(chunk).await {
                    Ok(chunk_outcomes) => {
                        crate::metrics::record_outcomes(&chunk_outcomes);
                        outcomes.extend(chunk_outcomes);
                    }
                    Err(error) => {
                        let unsent: Vec<_> = batch
                            .iter()
                            .skip(index.saturating_mul(batch_size))
                            .cloned()
                            .collect();
                        crate::metrics::record_failed(unsent.len());
                        return Err(PushSendError {
                            error,
                            outcomes,
                            unsent,
                        });
                    }
                }
            }
            Ok(outcomes)
        })
    }
}

impl PushReceiptSource for ExpoPushSender {
    fn receipts<'a>(&'a self, tickets: Vec<PushTicketId>) -> PushReceiptFuture<'a> {
        Box::pin(async move { self.fetch_receipts(&tickets).await })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(token: &str) -> PushMessage {
        let token = crate::DeviceToken::new(token).expect("valid test token");
        PushMessage::new(token, "Reminder", "Your session starts soon")
            .with_data("session_id", "abc")
    }

    #[test]
    fn a_message_serializes_into_expos_camel_case_shape() {
        let payload = serde_json::to_value(expo_message(
            &message("ExponentPushToken[x]").with_channel_id("reminders"),
        ))
        .expect("message should serialize");
        assert_eq!(payload["to"], "ExponentPushToken[x]");
        assert_eq!(payload["title"], "Reminder");
        assert_eq!(payload["body"], "Your session starts soon");
        assert_eq!(payload["sound"], "default");
        assert_eq!(payload["channelId"], "reminders");
        assert_eq!(payload["data"]["session_id"], "abc");
    }

    #[test]
    fn a_message_without_a_channel_omits_the_field_entirely() {
        let payload =
            serde_json::to_value(expo_message(&message("token"))).expect("message serializes");
        assert!(payload.get("channelId").is_none());
    }

    #[test]
    fn ticket_error_details_map_onto_neutral_rejections() {
        let parsed: ExpoTicket = serde_json::from_value(serde_json::json!({
            "status": "error",
            "details": {"error": "DeviceNotRegistered"}
        }))
        .expect("ticket should parse");
        assert_eq!(parsed.status, "error");
        assert_eq!(
            rejection(parsed.details.as_ref()),
            Some(PushRejection::DeviceNotRegistered)
        );
    }

    #[test]
    fn an_error_without_details_has_no_specific_rejection() {
        let parsed: ExpoTicket =
            serde_json::from_value(serde_json::json!({"status": "error"})).expect("ticket parses");
        assert_eq!(rejection(parsed.details.as_ref()), None);
    }

    #[test]
    fn receipts_parse_keyed_by_ticket_id() {
        let parsed: ExpoReceiptResponse = serde_json::from_value(serde_json::json!({
            "data": {
                "ticket-1": {"status": "ok"},
                "ticket-2": {"status": "error", "details": {"error": "MessageTooBig"}}
            }
        }))
        .expect("receipts should parse");
        let data = parsed.data.expect("receipts have data");
        assert_eq!(data["ticket-1"].status, OK_STATUS);
        assert_eq!(
            rejection(data["ticket-2"].details.as_ref()),
            Some(PushRejection::MessageTooBig)
        );
    }
}

#[cfg(test)]
mod guarded_transport_tests {
    use super::*;
    use axum::{Json, Router, http::StatusCode, routing::post};
    use baukit_http::RetryClass;
    use serde_json::{Value, json};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    async fn send_with_status(
        status: StatusCode,
        retry_after: Option<&'static str>,
    ) -> Result<PushError, Box<dyn std::error::Error>> {
        let app = Router::new().route(
            "/push/send",
            post(move || async move {
                let mut headers = HeaderMap::new();
                if let Some(value) = retry_after {
                    headers.insert(header::RETRY_AFTER, HeaderValue::from_static(value));
                }
                (status, headers, Json(json!({})))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let endpoint = format!("http://{}/push/send", listener.local_addr()?);
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.expect("Expo fixture");
        });
        let sender = ExpoPushSender::with_options(PushOptions::new(&endpoint)?)?;
        let message = PushMessage::new(crate::DeviceToken::new("token")?, "Reminder", "Ready");
        let error = sender
            .send(vec![message])
            .await
            .expect_err("non-success status fails the batch");
        task.abort();
        Ok(error.error)
    }

    #[test]
    fn an_open_circuit_or_full_bulkhead_is_a_local_refusal() {
        let open = push_error(&baukit_egress::EgressError::CircuitOpen {
            retry_after: std::time::Duration::from_secs(3),
        });
        assert_eq!(
            open,
            PushError::Refused {
                retry_after: std::time::Duration::from_secs(3)
            }
        );
        assert!(open.is_retryable());
        assert!(matches!(
            push_error(&baukit_egress::EgressError::Saturated),
            PushError::Refused { .. }
        ));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_send_refused_by_the_open_circuit_counts_as_failed()
    -> Result<(), Box<dyn std::error::Error>> {
        use metrics_util::debugging::{DebugValue, DebuggingRecorder};

        let app = Router::new().route(
            "/push/send",
            post(|| async { (StatusCode::BAD_GATEWAY, Json(json!({}))) }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let endpoint = format!("http://{}/push/send", listener.local_addr()?);
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.expect("Expo fixture");
        });
        let sender = ExpoPushSender::with_options(PushOptions::new(&endpoint)?)?;
        let message = PushMessage::new(crate::DeviceToken::new("token")?, "Reminder", "Ready");
        let mut refused = None;
        for _ in 0..50 {
            let error = sender
                .send(vec![message.clone()])
                .await
                .expect_err("the provider keeps failing")
                .error;
            if matches!(error, PushError::Refused { .. }) {
                refused = Some(error);
                break;
            }
        }
        assert!(refused.is_some(), "the circuit never opened");

        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let _guard = metrics::set_default_local_recorder(&recorder);
        let error = sender
            .send(vec![message])
            .await
            .expect_err("the circuit is still open")
            .error;
        task.abort();
        assert!(matches!(error, PushError::Refused { .. }));
        let failed = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .find(|(key, ..)| {
                key.key().name() == crate::PUSH_NOTIFICATIONS_TOTAL
                    && key
                        .key()
                        .labels()
                        .any(|label| label.key() == "outcome" && label.value() == "failed")
            });
        assert_eq!(
            failed.map(|(.., value)| value),
            Some(DebugValue::Counter(1))
        );
        Ok(())
    }

    #[tokio::test]
    async fn upstream_statuses_classify_into_transport_errors()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            send_with_status(StatusCode::TOO_MANY_REQUESTS, Some("12"))
                .await?
                .retry_after(),
            Some(std::time::Duration::from_secs(12))
        );
        assert!(matches!(
            send_with_status(StatusCode::UNAUTHORIZED, None).await?,
            PushError::Transport {
                class: RetryClass::Revoked
            }
        ));
        assert!(matches!(
            send_with_status(StatusCode::BAD_GATEWAY, None).await?,
            PushError::Transport {
                class: RetryClass::Unavailable
            }
        ));
        assert!(
            !send_with_status(StatusCode::BAD_REQUEST, None)
                .await?
                .is_retryable()
        );
        Ok(())
    }

    struct ReceiptFixture {
        endpoint: String,
        sends: Arc<AtomicUsize>,
        receipt_requests: Arc<AtomicUsize>,
        ready: Arc<AtomicBool>,
        task: tokio::task::JoinHandle<()>,
    }

    async fn start_receipt_fixture() -> Result<ReceiptFixture, Box<dyn std::error::Error>> {
        let sends = Arc::new(AtomicUsize::new(0));
        let receipt_requests = Arc::new(AtomicUsize::new(0));
        let ready = Arc::new(AtomicBool::new(false));
        let app = Router::new()
            .route(
                "/push/send",
                post({
                    let sends = Arc::clone(&sends);
                    move |Json(messages): Json<Vec<Value>>| {
                        let sends = Arc::clone(&sends);
                        async move {
                            assert_eq!(messages.len(), 1, "configured batch size");
                            let id = sends.fetch_add(1, Ordering::SeqCst);
                            Json(json!({"data":[{"status":"ok","id":format!("guarded-{id}")}]}))
                        }
                    }
                }),
            )
            .route(
                "/push/getReceipts",
                post({
                    let ready = Arc::clone(&ready);
                    let receipt_requests = Arc::clone(&receipt_requests);
                    move |Json(request): Json<Value>| {
                        let ready = Arc::clone(&ready);
                        let receipt_requests = Arc::clone(&receipt_requests);
                        async move {
                            receipt_requests.fetch_add(1, Ordering::SeqCst);
                            if !ready.load(Ordering::SeqCst) {
                                return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({})));
                            }
                            let data = request["ids"]
                                .as_array()
                                .expect("ids")
                                .iter()
                                .map(|id| (
                                    id.as_str().expect("ticket ID").to_owned(),
                                    json!({"status":"error","details":{"error":"DeviceNotRegistered"}}),
                                ))
                                .collect::<serde_json::Map<_,_>>();
                            (StatusCode::OK, Json(json!({"data":data})))
                        }
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let endpoint = format!("http://{}/push/send", listener.local_addr()?);
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.expect("Expo fixture");
        });
        Ok(ReceiptFixture {
            endpoint,
            sends,
            receipt_requests,
            ready,
            task,
        })
    }

    #[tokio::test]
    async fn guarded_batches_keep_accepted_tickets_when_receipts_fail()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture = start_receipt_fixture().await?;
        let ReceiptFixture {
            endpoint,
            sends,
            receipt_requests,
            ready,
            task,
        } = fixture;
        let options = PushOptions::new(&endpoint)?.with_batch_size(1)?;
        let sender = ExpoPushSender::with_options(options.clone())?.with_guarded_client(
            baukit_egress::GuardedClient::new(
                "expo",
                baukit_egress::EgressOptions::default()
                    .with_policy(baukit_egress::AddressPolicy::AllowLoopback),
            )?,
        );
        let messages = ["first", "second"]
            .into_iter()
            .map(|value| {
                PushMessage::new(
                    crate::DeviceToken::new(value).expect("token"),
                    "Reminder",
                    "Ready",
                )
            })
            .collect();
        let outcomes = sender.send(messages).await?;
        assert_eq!(sends.load(Ordering::SeqCst), 2);
        let tickets = outcomes
            .iter()
            .map(|outcome| match &outcome.status {
                PushDeliveryStatus::Accepted(id) => id.clone(),
                other => panic!("accepted ticket lost after receipt failure: {other:?}"),
            })
            .collect::<Vec<_>>();
        ready.store(true, Ordering::SeqCst);
        let receipts = sender.receipts(tickets.clone()).await?;
        assert_eq!(receipts.len(), 2);
        for id in &tickets {
            assert_eq!(
                receipts[id],
                PushReceipt::Rejected(PushRejection::DeviceNotRegistered)
            );
        }
        let blocked = ExpoPushSender::with_options(options)?.with_guarded_client(
            baukit_egress::GuardedClient::new("expo", baukit_egress::EgressOptions::default())?,
        );
        assert!(
            blocked
                .send(vec![PushMessage::new(
                    crate::DeviceToken::new("blocked")?,
                    "Reminder",
                    "Ready"
                )])
                .await
                .is_err()
        );
        assert!(blocked.receipts(tickets).await.is_err());
        assert_eq!(sends.load(Ordering::SeqCst), 2);
        assert_eq!(receipt_requests.load(Ordering::SeqCst), 3);
        task.abort();
        Ok(())
    }
}
