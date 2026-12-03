//! The smallest hub for `scripts/trace-e2e.sh` scenario `suite-peer-leaves`.
//!
//! It delivers `HUB_EVENTS` signed `family.membership_changed` events with
//! revisions 1..=N for one subject to `HUB_INBOUND_URL`, one at a time. Every
//! attempt takes a new delivery ID, and before posting it the hub logs the
//! SuiteInbox `Send` into the product database at `HUB_DATABASE_URL`. A failed
//! attempt is retried until it gets a 2xx or `HUB_DEADLINE_SECONDS` pass. After
//! every event is acknowledged it resends the first one once, which the inbox
//! answers as a duplicate. It prints `acked <revision>` per acknowledged event
//! and waits `HUB_PACE_MILLIS` before the next one.
//!
//! Settings: `HUB_INBOUND_URL`, `HUB_DATABASE_URL`, `HUB_RECEIVER_SECRET`,
//! `HUB_SOURCE_APP`, `HUB_EVENTS`, `HUB_DEADLINE_SECONDS`, `HUB_PACE_MILLIS`, and
//! `BAUKIT_TRACE_DIR`, which names the trace run.

use std::{
    error::Error,
    io::Write as _,
    time::{Duration, Instant},
};

use baukit_egress::{AddressPolicy, EgressError, EgressOptions, EgressRequest, GuardedClient};
use baukit_suite::platform::hub_stand_in::{InboxSendTrace, SignedDelivery};
use sqlx::PgPool;
use url::Url;

type HubError = Box<dyn Error + Send + Sync>;

const RETRY_PAUSE: Duration = Duration::from_millis(300);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const SUBJECT: &str = "suite-test|peer-leaves";

struct Hub {
    url: Url,
    secret: String,
    source: String,
    pool: PgPool,
    client: GuardedClient,
    trace: InboxSendTrace,
    deadline: Instant,
    attempts: u64,
    bodies: Vec<String>,
    run: String,
}

fn setting(name: &str) -> Result<String, HubError> {
    std::env::var(name).map_err(|_| format!("{name} is not set").into())
}

#[tokio::main]
async fn main() -> Result<(), HubError> {
    let events: u32 = setting("HUB_EVENTS")?.parse()?;
    let deadline = Duration::from_secs(setting("HUB_DEADLINE_SECONDS")?.parse()?);
    let pace = Duration::from_millis(setting("HUB_PACE_MILLIS")?.parse()?);
    let options = EgressOptions::default()
        .with_policy(AddressPolicy::AllowLoopback)
        .with_request_timeout(REQUEST_TIMEOUT)?;
    let mut hub = Hub {
        url: Url::parse(&setting("HUB_INBOUND_URL")?)?,
        secret: setting("HUB_RECEIVER_SECRET")?,
        source: setting("HUB_SOURCE_APP")?,
        pool: PgPool::connect(&setting("HUB_DATABASE_URL")?).await?,
        client: GuardedClient::new("hub", options)?,
        trace: InboxSendTrace::from_env("suite-hub")?,
        deadline: Instant::now() + deadline,
        attempts: 0,
        bodies: Vec::new(),
        run: uuid::Uuid::new_v4().simple().to_string(),
    };
    for revision in 1..=events {
        hub.deliver(revision).await?;
        writeln!(std::io::stdout().lock(), "acked {revision}")?;
        tokio::time::sleep(pace).await;
    }
    hub.deliver(1).await?;
    writeln!(std::io::stdout().lock(), "resent 1")?;
    Ok(())
}

impl Hub {
    /// Delivers one event until an attempt gets a 2xx. A resent event keeps
    /// the bytes of its first delivery.
    async fn deliver(&mut self, revision: u32) -> Result<(), HubError> {
        let event_id = format!("{}-{revision}", self.run);
        let index = usize::try_from(revision)?.saturating_sub(1);
        let body = match self.bodies.get(index) {
            Some(body) => body.clone(),
            None => {
                let body = self.body(&event_id, revision);
                self.bodies.push(body.clone());
                body
            }
        };
        loop {
            if Instant::now() > self.deadline {
                return Err(
                    format!("event {revision} not acknowledged before the deadline").into(),
                );
            }
            self.attempts += 1;
            let delivery_id = format!("{event_id}-a{}", self.attempts);
            self.trace
                .send(&self.pool, &delivery_id, &event_id, revision, false)
                .await?;
            let timestamp = jiff::Timestamp::now().as_second();
            let headers = SignedDelivery {
                source: &self.source,
                delivery_id: &delivery_id,
                timestamp,
                body: &body,
                tracestate: None,
            }
            .headers(self.secret.as_bytes())?;
            let request = EgressRequest::post(self.url.clone())
                .with_headers(headers)
                .with_body(body.clone());
            match self.client.execute(request).await {
                Ok(_) => return Ok(()),
                Err(error) => {
                    let status = match &error {
                        EgressError::Status { status, .. } => status.as_str().to_owned(),
                        _ => String::from("-"),
                    };
                    writeln!(
                        std::io::stderr().lock(),
                        "attempt {delivery_id} failed: {} {status}",
                        error.code()
                    )?;
                    tokio::time::sleep(RETRY_PAUSE).await;
                }
            }
        }
    }

    fn body(&self, event_id: &str, revision: u32) -> String {
        serde_json::json!({
            "eventId": event_id,
            "type": format!("{}.family.membership_changed", self.source),
            "userId": SUBJECT,
            "occurredAt": jiff::Timestamp::now().strftime("%Y-%m-%dT%H:%M:%SZ").to_string(),
            "sourceApp": self.source,
            "schemaVersion": 1,
            "payload": {
                "familyId": "0195f0e0-0000-7000-8000-000000000001",
                "suiteSubject": SUBJECT,
                "status": "active",
                "familyRole": "member",
                "revision": revision
            }
        })
        .to_string()
    }
}
