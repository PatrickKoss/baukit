#![cfg(test)]
#![cfg(feature = "platform")]
use axum::{
    Json, Router,
    extract::{Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use baukit_config::{LiveSecret, Secret};
use baukit_egress::{AddressPolicy, EgressOptions, GuardedClient};
use baukit_suite::platform::{
    Acknowledge, ChainedPrepared, ErasureReport, EventContext, HubClient, HubClientConfig,
    HubPreferences, InMemoryPlatformInbox, KnownSubjectLookup, KnownSubjects, PlatformError,
    PlatformEvent, PlatformEventDecoder, PlatformEventHandler, PlatformEventKind, PlatformInbox,
    ReceiptOutcome, deliver_erasure_receipt,
};
use jiff::Timestamp;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PRODUCT: &str = "example-product";
const SUBJECT: &str = "suite-dev|alice";
const ERASURE: Uuid = Uuid::from_u128(0x018f_1234_5678_7abc_8def_0123_4567_89ab);
const OCCURRED_AT: &str = "2026-10-18T10:00:00Z";
const BODY_LIMIT: usize = 16 * 1024;
const BODY_HASH: [u8; 32] = [7; 32];

fn event(event_type: &str, payload: &Value) -> Result<PlatformEvent, Box<dyn std::error::Error>> {
    let envelope = json!({
        "eventId": Uuid::new_v4().to_string(),
        "sourceApp": "identity_hub",
        "userId": SUBJECT,
        "type": format!("identity_hub.{event_type}"),
        "schemaVersion": 1,
        "occurredAt": OCCURRED_AT,
        "payload": payload,
    });
    let decoder = PlatformEventDecoder::new("identity_hub".to_owned(), None)?;
    Ok(decoder.decode(&serde_json::to_vec(&envelope)?, OCCURRED_AT.parse()?)?)
}

fn entitlements_changed() -> Result<PlatformEvent, Box<dyn std::error::Error>> {
    event(
        "entitlements.changed",
        &json!({"suiteSubject": SUBJECT, "product": PRODUCT, "revision": 7}),
    )
}

#[derive(Clone, Copy)]
enum Accounts {
    Known,
    Unknown,
    Down(PlatformError),
}
impl KnownSubjectLookup for Accounts {
    async fn is_known(&self, suite_subject: &str) -> Result<bool, PlatformError> {
        assert_eq!(suite_subject, SUBJECT);
        match self {
            Self::Known => Ok(true),
            Self::Unknown => Ok(false),
            Self::Down(error) => Err(*error),
        }
    }
}

/// Counts pulls in `prepare_at`, as the entitlement handler does, and remembers the request time.
#[derive(Default)]
struct Next {
    pulls: AtomicUsize,
    now: Mutex<Option<Timestamp>>,
}
impl PlatformEventHandler for Next {
    type Prepared = Acknowledge;
    async fn prepare(&self, event: &PlatformEvent) -> Result<Option<Acknowledge>, PlatformError> {
        self.prepare_at(event, Timestamp::now()).await
    }
    async fn prepare_at(
        &self,
        _: &PlatformEvent,
        now: Timestamp,
    ) -> Result<Option<Acknowledge>, PlatformError> {
        self.pulls.fetch_add(1, Ordering::SeqCst);
        *self.now.lock().expect("now") = Some(now);
        Ok(Some(Acknowledge))
    }
    async fn handle(
        &self,
        _: &PlatformEvent,
        _: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        Ok(())
    }
}

#[tokio::test]
async fn an_unknown_person_is_acknowledged_without_a_pull() -> TestResult {
    let next = Arc::new(Next::default());
    let handler = KnownSubjects::new(Arc::new(Accounts::Unknown), Arc::clone(&next));
    let inbox = InMemoryPlatformInbox::default();
    let event = entitlements_changed()?;
    for expected in [ReceiptOutcome::Applied, ReceiptOutcome::Duplicate] {
        assert_eq!(inbox.receive(&event, BODY_HASH, &handler).await?, expected);
    }
    assert_eq!(next.pulls.load(Ordering::SeqCst), 0);
    Ok(())
}

#[tokio::test]
async fn a_store_that_is_down_leaves_the_event_open_for_the_next_delivery() -> TestResult {
    let next = Arc::new(Next::default());
    let inbox = InMemoryPlatformInbox::default();
    let event = entitlements_changed()?;
    for error in [PlatformError::Unavailable, PlatformError::Invalid] {
        let handler = KnownSubjects::new(Arc::new(Accounts::Down(error)), Arc::clone(&next));
        assert_eq!(
            inbox.receive(&event, BODY_HASH, &handler).await,
            Err(PlatformError::Unavailable)
        );
    }
    assert_eq!(next.pulls.load(Ordering::SeqCst), 0);

    let handler = KnownSubjects::new(Arc::new(Accounts::Known), Arc::clone(&next));
    assert_eq!(
        inbox.receive(&event, BODY_HASH, &handler).await?,
        ReceiptOutcome::Applied
    );
    assert_eq!(next.pulls.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn a_failed_handle_after_known_subject_leaves_the_event_open_for_retry() -> TestResult {
    struct FailOnce(AtomicBool);
    impl PlatformEventHandler for FailOnce {
        type Prepared = Acknowledge;
        async fn prepare(&self, _: &PlatformEvent) -> Result<Option<Acknowledge>, PlatformError> {
            Ok(None)
        }
        async fn handle(
            &self,
            _: &PlatformEvent,
            _: &mut EventContext<'_>,
        ) -> Result<(), PlatformError> {
            if !self.0.swap(true, Ordering::SeqCst) {
                return Err(PlatformError::Unavailable);
            }
            Ok(())
        }
    }

    let next = Arc::new(FailOnce(AtomicBool::new(false)));
    let handler = KnownSubjects::new(Arc::new(Accounts::Known), Arc::clone(&next));
    let inbox = InMemoryPlatformInbox::default();
    let event = entitlements_changed()?;
    assert_eq!(
        inbox.receive(&event, BODY_HASH, &handler).await,
        Err(PlatformError::Unavailable)
    );
    assert_eq!(
        inbox.receive(&event, BODY_HASH, &handler).await?,
        ReceiptOutcome::Applied
    );
    assert_eq!(
        inbox.receive(&event, BODY_HASH, &handler).await?,
        ReceiptOutcome::Duplicate
    );
    Ok(())
}

#[tokio::test]
async fn a_known_person_reaches_the_next_handler_with_the_request_time() -> TestResult {
    let next = Arc::new(Next::default());
    let handler = KnownSubjects::new(Arc::new(Accounts::Known), Arc::clone(&next));
    let now = Timestamp::from_second(1_800_000_000)?;
    let prepared = handler.prepare_at(&entitlements_changed()?, now).await?;
    assert!(matches!(prepared, Some(ChainedPrepared::Next(_))));
    assert_eq!(*next.now.lock().expect("now"), Some(now));
    Ok(())
}

#[tokio::test]
async fn other_events_of_an_unknown_person_reach_the_next_handler() -> TestResult {
    let next = Arc::new(Next::default());
    let accounts = Accounts::Down(PlatformError::Unavailable);
    let handler = KnownSubjects::new(Arc::new(accounts), Arc::clone(&next));
    let inbox = InMemoryPlatformInbox::default();
    inbox
        .receive(&erasure_requested()?, BODY_HASH, &handler)
        .await?;
    assert_eq!(next.pulls.load(Ordering::SeqCst), 1);
    Ok(())
}

type Answers = Arc<Mutex<VecDeque<(u16, Value)>>>;

struct ScriptedHub {
    answers: Answers,
    client: Arc<HubClient>,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for ScriptedHub {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn answer(State(answers): State<Answers>, _: Request) -> Response {
    let (status, body) = answers
        .lock()
        .expect("answers")
        .pop_front()
        .expect("a scripted answer");
    (StatusCode::from_u16(status).expect("status"), Json(body)).into_response()
}

impl ScriptedHub {
    async fn start(
        answers: impl IntoIterator<Item = (u16, Value)>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let answers = Arc::new(Mutex::new(answers.into_iter().collect::<VecDeque<_>>()));
        let app = Router::new()
            .fallback(answer)
            .with_state(Arc::clone(&answers));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let config = HubClientConfig {
            api_url: format!("http://{}", listener.local_addr()?),
            token: Some(LiveSecret::fixed(Secret::new(format!(
                "sbsvc_{}",
                Uuid::new_v4().simple()
            )))),
            ..HubClientConfig::default()
        };
        let guarded = GuardedClient::new(
            "hub",
            EgressOptions::default()
                .with_policy(AddressPolicy::AllowLoopback)
                .with_error_body_limit(BODY_LIMIT)?,
        )?;
        let client = Arc::new(HubClient::new(&config, PRODUCT, guarded)?);
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.expect("scripted hub");
        });
        Ok(Self {
            answers,
            client,
            server,
        })
    }
    fn unused_answers(&self) -> usize {
        self.answers.lock().expect("answers").len()
    }
}

fn refusal(status: u16, code: &str) -> (u16, Value) {
    (status, json!({"error": {"code": code}}))
}

fn receipt(state: &str) -> (u16, Value) {
    (
        200,
        json!({"productId": PRODUCT, "state": state, "errorCode": null, "reportedAt": 1_800_000_000}),
    )
}

fn erasure_requested() -> Result<PlatformEvent, Box<dyn std::error::Error>> {
    event(
        "account.erasure_requested",
        &json!({"suiteSubject": SUBJECT, "erasureId": ERASURE}),
    )
}

#[tokio::test]
async fn only_a_completed_report_the_hub_holds_counts_as_delivered() -> TestResult {
    let cases = [
        (receipt("completed"), true),
        (refusal(409, "erasure_finalized"), true),
        (refusal(409, "erasure_receipt_conflict"), true),
        (refusal(409, "another_conflict"), false),
        (refusal(404, "erasure_finalized"), false),
        (refusal(404, "erasure_request_not_found"), false),
        (refusal(403, "erasure_product_mismatch"), false),
        (refusal(400, "erasure_receipt_invalid"), false),
        (refusal(503, "platform_unavailable"), false),
    ];
    for (answer, delivered) in cases {
        let hub = ScriptedHub::start([answer.clone()]).await?;
        let result = deliver_erasure_receipt(&hub.client, ERASURE, ErasureReport::Completed).await;
        let expected = if delivered {
            Ok(())
        } else {
            Err(PlatformError::Unavailable)
        };
        assert_eq!(result, expected, "{answer:?}");
        assert_eq!(hub.unused_answers(), 0);
    }
    Ok(())
}

#[tokio::test]
async fn a_failed_erasure_stays_open_whatever_the_hub_answers() -> TestResult {
    for answer in [
        receipt("failed"),
        refusal(409, "erasure_receipt_conflict"),
        refusal(409, "erasure_finalized"),
        refusal(503, "platform_unavailable"),
    ] {
        let hub = ScriptedHub::start([answer]).await?;
        let report = ErasureReport::Failed {
            error_code: "store_unavailable",
        };
        assert_eq!(
            deliver_erasure_receipt(&hub.client, ERASURE, report).await,
            Err(PlatformError::Unavailable)
        );
        assert_eq!(hub.unused_answers(), 0);
    }
    Ok(())
}

/// Delivers the receipt in `prepare` and loses the first write of the event's own receipt.
struct ErasureHandler {
    hub: Arc<HubClient>,
    crashed: AtomicBool,
}
impl PlatformEventHandler for ErasureHandler {
    type Prepared = Acknowledge;
    async fn prepare(&self, event: &PlatformEvent) -> Result<Option<Acknowledge>, PlatformError> {
        let PlatformEventKind::ErasureRequested(request) = event.kind() else {
            return Err(PlatformError::Invalid);
        };
        deliver_erasure_receipt(&self.hub, request.erasure_id, ErasureReport::Completed).await?;
        Ok(self.crashed.load(Ordering::SeqCst).then_some(Acknowledge))
    }
    async fn handle(
        &self,
        _: &PlatformEvent,
        _: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        self.crashed.store(true, Ordering::SeqCst);
        Err(PlatformError::Unavailable)
    }
}

#[tokio::test]
async fn a_crash_after_the_delivery_ends_in_one_handled_event() -> TestResult {
    let hub = ScriptedHub::start([receipt("completed"), refusal(409, "erasure_finalized")]).await?;
    let handler = ErasureHandler {
        hub: Arc::clone(&hub.client),
        crashed: AtomicBool::new(false),
    };
    let inbox = InMemoryPlatformInbox::default();
    let event = erasure_requested()?;
    assert_eq!(
        inbox.receive(&event, BODY_HASH, &handler).await,
        Err(PlatformError::Unavailable)
    );
    for expected in [ReceiptOutcome::Applied, ReceiptOutcome::Duplicate] {
        assert_eq!(inbox.receive(&event, BODY_HASH, &handler).await?, expected);
    }
    assert_eq!(hub.unused_answers(), 0);
    Ok(())
}

fn preferences(revision: u64, quiet_hours: &Value, per_product: &Value) -> (u16, Value) {
    (
        200,
        json!({
            "quietHours": quiet_hours,
            "digest": {"enabled": false},
            "perProduct": per_product,
            "marketingConsent": false,
            "marketingConsentedAt": null,
            "revision": revision,
        }),
    )
}

#[tokio::test]
async fn preferences_carry_the_quiet_hours_and_only_the_switch_of_the_product() -> TestResult {
    let quiet = json!({"start": "22:30", "end": "06:00", "timeZone": "Europe/Berlin"});
    let hub = ScriptedHub::start([
        preferences(
            4,
            &quiet,
            &json!({PRODUCT: {"push": false}, "other": {"push": true}}),
        ),
        preferences(0, &Value::Null, &json!({"other": {"push": true}})),
    ])
    .await?;
    let reader = HubPreferences::new(Arc::clone(&hub.client));

    let answer = reader.read(SUBJECT, 4).await?.ok_or("preferences")?;
    let quiet = answer.quiet_hours.ok_or("quiet hours")?;
    assert_eq!(quiet.start, jiff::civil::time(22, 30, 0, 0));
    assert_eq!(quiet.end, jiff::civil::time(6, 0, 0, 0));
    assert_eq!(quiet.time_zone.iana_name(), Some("Europe/Berlin"));
    assert_eq!((answer.push, answer.revision), (Some(false), 4));

    let answer = reader.read(SUBJECT, 0).await?.ok_or("preferences")?;
    assert_eq!(answer.quiet_hours, None);
    assert_eq!((answer.push, answer.revision), (None, 0));
    Ok(())
}

#[tokio::test]
async fn an_answer_older_than_its_event_is_read_again() -> TestResult {
    let hub = ScriptedHub::start(
        [6, 7, 8].map(|revision| preferences(revision, &Value::Null, &json!({}))),
    )
    .await?;
    let reader = HubPreferences::new(Arc::clone(&hub.client));
    assert_eq!(
        reader.read(SUBJECT, 7).await,
        Err(PlatformError::Unavailable)
    );
    for expected in [7, 8] {
        let answer = reader.read(SUBJECT, 7).await?.ok_or("preferences")?;
        assert_eq!(answer.revision, expected);
    }
    Ok(())
}

#[tokio::test]
async fn only_an_unknown_subject_has_no_preferences() -> TestResult {
    let bad_time = json!({"start": "25:00", "end": "06:00", "timeZone": "Europe/Berlin"});
    let bad_zone = json!({"start": "22:00", "end": "06:00", "timeZone": "Mars/Olympus"});
    let hub = ScriptedHub::start([
        refusal(404, "platform_subject_not_found"),
        refusal(404, "not_found"),
        refusal(403, "platform_scope_missing"),
        refusal(503, "platform_unavailable"),
        (200, json!({"revision": "seven"})),
        preferences(7, &bad_time, &json!({})),
        preferences(7, &bad_zone, &json!({})),
    ])
    .await?;
    let reader = HubPreferences::new(Arc::clone(&hub.client));
    assert_eq!(reader.read(SUBJECT, 7).await, Ok(None));
    while hub.unused_answers() > 0 {
        assert_eq!(
            reader.read(SUBJECT, 7).await,
            Err(PlatformError::Unavailable)
        );
    }
    Ok(())
}
