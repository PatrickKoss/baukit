//! The hub for `scripts/trace-e2e.sh` scenario `membership-cache`.
//!
//! It answers `GET /platform/v1/accounts/{subject}/organizations` for one caller, who is a member of
//! two organizations, and calls the product's membership route with the caller's token. In the first
//! organization it removes the member and delivers the event while the product's hub read is in
//! flight. In the second it changes a cached member to Billing. The read answers and the deliveries
//! carry the hub's trace clock in `tracestate`. Before each delivery the hub logs the SuiteInbox `Send`
//! into the product database. It writes the hub's trace before it compares the
//! answers, so a reverted bug also leaves a trace.
//!
//! Settings: `HUB_LISTEN`, `HUB_API_URL`, `HUB_RECEIVER_SECRET`, `HUB_SOURCE_APP`, `HUB_USER_TOKEN`,
//! `HUB_DATABASE_URL` and `BAUKIT_TRACE_DIR`.

use std::{
    collections::HashMap,
    error::Error,
    io::Write as _,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::Duration,
};

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header::AUTHORIZATION},
    response::{IntoResponse, Response},
    routing::get,
};
use baukit_egress::{AddressPolicy, EgressError, EgressOptions, EgressRequest, GuardedClient};
use baukit_suite::platform::{
    MembershipHubTrace,
    hub_stand_in::{InboxSendTrace, SignedDelivery},
};
use baukit_trace::tracestate_with_clock;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::sync::Notify;
use url::Url;
use uuid::Uuid;

type HubError = Box<dyn Error + Send + Sync>;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const READ_TIMEOUT: Duration = Duration::from_secs(15);
/// `scripts/trace-e2e.sh` looks for this line as the proof of the fault.
const FAULT: &str = "the removal arrived while the hub read was in flight";
const STUDIO: Uuid = Uuid::from_u128(0x0a);
const ATELIER: Uuid = Uuid::from_u128(0x0b);

struct Hub {
    roles: Mutex<HashMap<Uuid, &'static str>>,
    subject: Mutex<Option<String>>,
    trace: MembershipHubTrace,
    hold: AtomicBool,
    started: Notify,
    gate: Notify,
}

impl Hub {
    fn items(&self) -> Result<Vec<Value>, HubError> {
        let roles = self.roles.lock().map_err(|_| "hub roles lock poisoned")?;
        Ok(roles
            .iter()
            .map(|(id, role)| json!({"organizationId": id, "accountRole": role}))
            .collect())
    }

    fn set(&self, organization_id: Uuid, role: Option<&'static str>) -> Result<(), HubError> {
        let mut roles = self.roles.lock().map_err(|_| "hub roles lock poisoned")?;
        match role {
            Some(role) => roles.insert(organization_id, role),
            None => roles.remove(&organization_id),
        };
        Ok(())
    }

    fn subject(&self) -> Result<String, HubError> {
        self.subject
            .lock()
            .map_err(|_| "hub subject lock poisoned")?
            .clone()
            .ok_or_else(|| "the product never read the membership".into())
    }

    /// The answer is fixed before the hold, so a change made during the hold is newer than it.
    async fn answer(&self, subject: String) -> Result<Response, HubError> {
        *self
            .subject
            .lock()
            .map_err(|_| "hub subject lock poisoned")? = Some(subject);
        let items = self.items()?;
        let clock = self.trace.answered();
        if self.hold.swap(false, Ordering::SeqCst) {
            self.started.notify_one();
            self.gate.notified().await;
        }
        let mut response = Json(json!({"items": items, "nextCursor": null})).into_response();
        if let Some(clock) = clock {
            let tracestate = HeaderValue::from_str(&tracestate_with_clock(None, clock))?;
            response.headers_mut().insert("tracestate", tracestate);
        }
        Ok(response)
    }
}

async fn organizations(State(hub): State<Arc<Hub>>, Path(subject): Path<String>) -> Response {
    hub.answer(subject)
        .await
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// The SuiteInbox `Send` lines. An organization event has no revision of its own, so each one takes
/// its place in the delivery order.
struct Sends {
    pool: PgPool,
    trace: InboxSendTrace,
    revision: AtomicU32,
}

impl Sends {
    async fn log(&self, event_id: &str) -> Result<(), HubError> {
        let revision = self.revision.fetch_add(1, Ordering::SeqCst) + 1;
        self.trace
            .send(&self.pool, event_id, event_id, revision, false)
            .await?;
        Ok(())
    }
}

/// The product under test, as the hub and the member reach it.
#[derive(Clone)]
struct Product {
    api: Url,
    client: GuardedClient,
    secret: String,
    source: String,
    token: HeaderValue,
    sends: Arc<Sends>,
}

impl Product {
    async fn membership(&self, organization_id: Uuid) -> Result<u16, HubError> {
        let url = self
            .api
            .join(&format!("/organizations/{organization_id}/membership"))?;
        let headers = HeaderMap::from_iter([(AUTHORIZATION, self.token.clone())]);
        let request = EgressRequest::get(url).with_headers(headers);
        match self.client.execute(request).await {
            Ok(response) => Ok(response.status().as_u16()),
            Err(EgressError::Status { status, .. }) => Ok(status.as_u16()),
            Err(error) => Err(error.into()),
        }
    }

    async fn deliver(
        &self,
        organization_id: Uuid,
        subject: &str,
        (status, role): (&str, &str),
        clock: Option<u64>,
    ) -> Result<(), HubError> {
        let now = jiff::Timestamp::now();
        let event_id = Uuid::new_v4().to_string();
        let body = json!({
            "eventId": event_id,
            "type": format!("{}.organization.membership_changed", self.source),
            "userId": subject,
            "occurredAt": now.strftime("%Y-%m-%dT%H:%M:%SZ").to_string(),
            "sourceApp": self.source,
            "schemaVersion": 1,
            "payload": {
                "organizationId": organization_id,
                "suiteSubject": subject,
                "status": status,
                "accountRole": role
            }
        })
        .to_string();
        let tracestate = clock.map(|clock| tracestate_with_clock(None, clock));
        let headers = SignedDelivery {
            source: &self.source,
            delivery_id: &event_id,
            timestamp: now.as_second(),
            body: &body,
            tracestate: tracestate.as_deref(),
        }
        .headers(self.secret.as_bytes())?;
        self.sends.log(&event_id).await?;
        let request = EgressRequest::post(self.api.join("/platform/inbound")?)
            .with_headers(headers)
            .with_body(body);
        self.client.execute(request).await?;
        Ok(())
    }
}

/// Answers that differed from the expected ones.
#[derive(Default)]
struct Mismatches(Vec<String>);

impl Mismatches {
    fn expect(&mut self, what: &str, answer: u16, expected: u16) -> Result<(), HubError> {
        writeln!(std::io::stdout().lock(), "{what}: {answer}")?;
        if answer != expected {
            self.0
                .push(format!("{what}: {answer}, expected {expected}"));
        }
        Ok(())
    }
}

async fn removal_during_a_read(
    hub: &Hub,
    product: &Product,
    mismatches: &mut Mismatches,
) -> Result<(), HubError> {
    hub.hold.store(true, Ordering::SeqCst);
    let reader = product.clone();
    let read = tokio::spawn(async move { reader.membership(STUDIO).await });
    tokio::time::timeout(READ_TIMEOUT, hub.started.notified()).await?;
    let subject = hub.subject()?;
    hub.set(STUDIO, None)?;
    let clock = hub.trace.removed(STUDIO, &subject).await;
    let delivered = product
        .deliver(STUDIO, &subject, ("removed", "member"), clock)
        .await;
    if delivered.is_ok() {
        writeln!(std::io::stdout().lock(), "{FAULT}")?;
    }
    hub.gate.notify_one();
    let overtaken = read.await??;
    delivered?;
    mismatches.expect("read overtaken by the removal", overtaken, 403)?;
    let after = product.membership(STUDIO).await?;
    mismatches.expect("read after the removal", after, 403)
}

async fn cached_role_change(
    hub: &Hub,
    product: &Product,
    mismatches: &mut Mismatches,
) -> Result<(), HubError> {
    for what in ["member, read from the hub", "member, read from the cache"] {
        let answer = product.membership(ATELIER).await?;
        mismatches.expect(what, answer, 200)?;
    }
    let subject = hub.subject()?;
    hub.set(ATELIER, Some("billing"))?;
    let clock = hub.trace.role_changed(ATELIER, &subject).await;
    product
        .deliver(ATELIER, &subject, ("active", "billing"), clock)
        .await?;
    let answer = product.membership(ATELIER).await?;
    mismatches.expect("read after the change to billing", answer, 403)
}

fn setting(name: &str) -> Result<String, HubError> {
    std::env::var(name).map_err(|_| format!("{name} is not set").into())
}

#[tokio::main]
async fn main() -> Result<(), HubError> {
    let hub = Arc::new(Hub {
        roles: Mutex::new(HashMap::from([(STUDIO, "member"), (ATELIER, "member")])),
        subject: Mutex::default(),
        trace: MembershipHubTrace::from_env("membership-hub")?,
        hold: AtomicBool::new(false),
        started: Notify::new(),
        gate: Notify::new(),
    });
    let options = EgressOptions::default()
        .with_policy(AddressPolicy::AllowLoopback)
        .with_request_timeout(REQUEST_TIMEOUT)?;
    let mut token = HeaderValue::from_str(&format!("Bearer {}", setting("HUB_USER_TOKEN")?))?;
    token.set_sensitive(true);
    let product = Product {
        api: Url::parse(&setting("HUB_API_URL")?)?,
        client: GuardedClient::new("product", options)?,
        secret: setting("HUB_RECEIVER_SECRET")?,
        source: setting("HUB_SOURCE_APP")?,
        token,
        sends: Arc::new(Sends {
            pool: PgPool::connect(&setting("HUB_DATABASE_URL")?).await?,
            trace: InboxSendTrace::from_env("suite-hub")?,
            revision: AtomicU32::new(0),
        }),
    };
    let listener = tokio::net::TcpListener::bind(setting("HUB_LISTEN")?).await?;
    let app = Router::new()
        .route(
            "/platform/v1/accounts/{subject}/organizations",
            get(organizations),
        )
        .with_state(Arc::clone(&hub));
    tokio::spawn(async move { axum::serve(listener, app).await });

    let mut mismatches = Mismatches::default();
    removal_during_a_read(&hub, &product, &mut mismatches).await?;
    cached_role_change(&hub, &product, &mut mismatches).await?;
    hub.trace.finish().await?;
    if mismatches.0.is_empty() {
        return Ok(());
    }
    Err(mismatches.0.join("; ").into())
}
