use std::{collections::BTreeMap, sync::Arc, time::Duration};

use baukit_core::clock::Clock as _;
use baukit_test::SimClock;
use jiff::SignedDuration;
use uuid::Uuid;

use super::tests::MemoryStore;
use super::{ApiTokenError, ApiTokenFormat, ApiTokenPolicyRejection, ApiTokenService, NewApiToken};

#[tokio::test(start_paused = true)]
async fn verify_reads_expiry_against_the_service_clock() {
    let clock = SimClock::from_seed(5);
    let service = ApiTokenService::new(Arc::new(MemoryStore::default())).with_clock(clock);
    assert!(format!("{service:?}").contains("ApiTokenService"));
    let owner_id = Uuid::now_v7();
    let expires_at = clock.now() + SignedDuration::from_mins(1);
    let issued = service
        .issue(
            owner_id,
            NewApiToken::new("Automation", ["records:read"], expires_at),
        )
        .await
        .expect("issue token");
    assert_eq!(issued.token.created_at, clock.epoch());
    service.verify(&issued.secret).await.expect("fresh token");

    let revocable = service
        .issue(
            owner_id,
            NewApiToken::new("Revocable", ["records:read"], expires_at),
        )
        .await
        .expect("issue revocable");
    service
        .revoke(owner_id, revocable.token.id)
        .await
        .expect("revoke token");
    assert!(matches!(
        service.verify(&revocable.secret).await,
        Err(ApiTokenError::Invalid)
    ));

    tokio::time::advance(Duration::from_secs(120)).await;

    assert!(matches!(
        service.verify(&issued.secret).await,
        Err(ApiTokenError::Expired)
    ));
}

#[test]
fn policy_rejection_details_and_token_format_checks_match_contract() {
    let rejection = ApiTokenPolicyRejection::new("token_limit_reached")
        .expect("code")
        .with_detail("maxTokens", 10)
        .expect("detail");
    assert_eq!(
        rejection.details(),
        &BTreeMap::from([("maxTokens".to_owned(), 10)])
    );

    let format = ApiTokenFormat::new("bk_").expect("format");
    let generated = format.generate_secret().expect("generate");
    assert!(format.is_well_formed(&generated.secret));
    assert!(!format.is_well_formed(&generated.secret[..generated.secret.len() - 1]));
    let wrong_marker = format!("xx_{}", &generated.secret[3..]);
    assert!(!format.is_well_formed(&wrong_marker));
    let non_alnum = format!("{}-", &generated.secret[..generated.secret.len() - 1]);
    assert!(!format.is_well_formed(&non_alnum));
}
