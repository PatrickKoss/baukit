use std::{sync::Arc, time::Duration};

use baukit_core::clock::Clock as _;
use baukit_test::SimClock;
use jiff::SignedDuration;
use uuid::Uuid;

use super::tests::MemoryStore;
use super::{ApiTokenError, ApiTokenService, NewApiToken};

#[tokio::test(start_paused = true)]
async fn verify_reads_expiry_against_the_service_clock() {
    let clock = SimClock::from_seed(5);
    let service = ApiTokenService::new(Arc::new(MemoryStore::default())).with_clock(clock);
    let issued = service
        .issue(
            Uuid::now_v7(),
            NewApiToken::new("Automation").expiring_at(clock.now() + SignedDuration::from_mins(1)),
        )
        .await
        .expect("issue token");
    assert_eq!(issued.token.created_at, clock.epoch());
    service.verify(&issued.secret).await.expect("fresh token");

    tokio::time::advance(Duration::from_secs(120)).await;

    assert!(matches!(
        service.verify(&issued.secret).await,
        Err(ApiTokenError::Expired)
    ));
}
