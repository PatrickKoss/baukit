//! Hub events that name a product other than the one that receives them.

use std::{
    error::Error,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use axum::http::StatusCode;
use baukit_config::{LiveSecret, Secret};
use baukit_suite::platform::{
    EntitlementEventHandler, EntitlementSnapshot, EntitlementSource, EntitlementSourceError,
    EventContext, InMemoryEntitlementCache, InMemoryPlatformInbox, PlatformError, PlatformEvent,
    PlatformEventDecoder, PlatformEventHandler, PlatformReceiver, Unprepared,
    hub_stand_in::SignedDelivery, router,
};
use jiff::Timestamp;
use serde_json::json;
use tower::ServiceExt as _;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const SECRET: &str = "receiver-secret";
const PRODUCT: &str = "shop";

struct NoHub;

impl EntitlementSource for NoHub {
    async fn pull(&self, _: &str, _: &str) -> Result<EntitlementSnapshot, EntitlementSourceError> {
        Err(EntitlementSourceError::Unavailable)
    }
}

#[derive(Default)]
struct Seats(AtomicUsize);

impl PlatformEventHandler for Seats {
    type Prepared = Unprepared;

    async fn handle(
        &self,
        _: &PlatformEvent,
        _: &mut EventContext<'_>,
    ) -> Result<(), PlatformError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

fn seat_changed(product: &str) -> String {
    json!({
        "eventId": format!("seat-{product}"),
        "type": "hub.seat.changed",
        "userId": "suite|person-1",
        "occurredAt": format!("{:.0}", Timestamp::now()),
        "sourceApp": "hub",
        "schemaVersion": 1,
        "payload": {
            "organizationId": "018f1234-5678-7abc-8def-012345678901",
            "product": product,
            "suiteSubject": "suite|person-1",
            "assigned": true,
        },
    })
    .to_string()
}

fn handler(seats: &Arc<Seats>) -> EntitlementEventHandler<InMemoryEntitlementCache, NoHub, Seats> {
    EntitlementEventHandler::new(
        PRODUCT.to_owned(),
        Arc::new(InMemoryEntitlementCache::default()),
        Arc::new(NoHub),
        Arc::clone(seats),
    )
}

async fn deliver(seats: &Arc<Seats>, product: &str) -> TestResult<StatusCode> {
    let receiver = PlatformReceiver::new(
        PlatformEventDecoder::new("hub".to_owned(), None)?,
        LiveSecret::fixed(Secret::new(SECRET.to_owned())),
        None,
        Arc::new(InMemoryPlatformInbox::default()),
        Arc::new(handler(seats)),
    )?;
    let request = SignedDelivery {
        source: "hub",
        delivery_id: "delivery-1",
        timestamp: Timestamp::now().as_second(),
        body: &seat_changed(product),
        tracestate: None,
    }
    .request(SECRET.as_bytes())?;
    Ok(router(receiver).oneshot(request).await?.status())
}

#[tokio::test]
async fn a_seat_event_reaches_only_the_product_it_names() -> TestResult {
    let seats = Arc::new(Seats::default());
    let foreign = deliver(&seats, "another-product").await?;
    assert_eq!(foreign, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(seats.0.load(Ordering::SeqCst), 0);

    assert_eq!(deliver(&seats, PRODUCT).await?, StatusCode::NO_CONTENT);
    assert_eq!(seats.0.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn an_inbox_that_skips_preparation_cannot_pass_on_a_foreign_seat_event() -> TestResult {
    let seats = Arc::new(Seats::default());
    let event = PlatformEventDecoder::new("hub".to_owned(), None)?
        .decode(seat_changed("another-product").as_bytes(), Timestamp::now())?;
    assert_eq!(
        handler(&seats)
            .handle(&event, &mut EventContext::detached())
            .await,
        Err(PlatformError::Invalid)
    );
    assert_eq!(seats.0.load(Ordering::SeqCst), 0);
    Ok(())
}
