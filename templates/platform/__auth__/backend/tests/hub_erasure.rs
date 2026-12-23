use std::{error::Error, sync::Arc, time::Duration};

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use baukit_suite::platform::{
    EntitlementCache as _, EntitlementSnapshot, PostgresEntitlementCache,
};
use tower::ServiceExt as _;

use {{ context.app_crate }}_bin::platform::product_erasure;

use crate::{
    conformance::{AUDIENCE, composed_router},
    support::{erasure::erasure_fixture, organization_hub},
};

const HUB: &str = "http://127.0.0.1:1";
const LOGIN: &str = "hub-erasure-login";
const SUITE_SUBJECT: &str = "suite|hub-erasure-login";
const PRODUCT: &str = "{{ context.app_crate }}";

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn deleting_the_account_erases_the_entitlements_of_its_suite_subject()
-> Result<(), Box<dyn Error>> {
    let mut fixture = erasure_fixture().await?;
    let config = organization_hub::settings(HUB);
    fixture.erasure.product = Arc::new(product_erasure(&config));
    let pool = fixture.erasure.service.store().pool().clone();
    let cache = PostgresEntitlementCache::new(pool.clone());
    let entitlement = EntitlementSnapshot {
        subject: SUITE_SUBJECT.to_owned(),
        product_id: PRODUCT.to_owned(),
        tier: "paid".to_owned(),
        features: vec!["export".to_owned()],
        revision: 1,
        valid_until: jiff::Timestamp::now().as_second() + 3600,
        grace_until: None,
    };
    PostgresEntitlementCache::store_in_transaction(&entitlement, &mut *pool.acquire().await?)
        .await?;
    assert_eq!(cache.revision(SUITE_SUBJECT, PRODUCT).await?, 1);

    let issuer = baukit_test::MockOidcServer::start().await?;
    let api = composed_router(&issuer, fixture.erasure.clone(), config).await?;
    let token = issuer.mint(&issuer.claims(LOGIN, AUDIENCE, Duration::from_secs(60))?)?;
    let request = Request::delete("/me")
        .header(
            header::AUTHORIZATION,
            baukit_test::authorization_header(&token)?,
        )
        .header("idempotency-key", "hub-erasure-key-01")
        .body(Body::empty())?;
    assert_eq!(api.oneshot(request).await?.status(), StatusCode::OK);

    assert_eq!(cache.revision(SUITE_SUBJECT, PRODUCT).await?, 0);
    Ok(())
}
