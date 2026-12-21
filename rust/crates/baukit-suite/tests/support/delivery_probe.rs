use super::*;

/// The egress breaker of the peer client opens after this many failed calls.
const BREAKER_MIN_CALLS: usize = 10;

/// Disables the link and returns the time its first probe is due.
async fn disable(
    context: &SuiteContext,
    owner: Uuid,
    link: Uuid,
) -> Result<Timestamp, Box<dyn Error>> {
    let now = Timestamp::now();
    for _ in 0..SUITE_CIRCUIT_FAILURES {
        context
            .store
            .record_delivery(owner, link, DeliveryAction::Retry { after: None }, now)
            .await?;
    }
    Ok(probe(context, owner, link).await?.1.ok_or("no probe")?)
}

async fn probe(
    context: &SuiteContext,
    owner: Uuid,
    link: Uuid,
) -> Result<(u32, Option<Timestamp>), Box<dyn Error>> {
    let link = context
        .store
        .find_link_for_owner(link, owner)
        .await?
        .ok_or("no link")?;
    Ok((link.failed_probes, link.next_probe_at))
}

fn delivery(link: Uuid, now: Timestamp) -> SuiteDeliverJobV1 {
    let event = SuiteEvent::connection_test(Uuid::now_v7(), now);
    SuiteDeliverJobV1::new(link, event.envelope("remote", "alpha"), false)
}

/// Fails calls to the peer of the link until its egress breaker is open.
async fn open_breaker(context: &SuiteContext, link: &SuiteLink) -> TestResult {
    let peer = context
        .registry
        .active_peer(&link.peer_app)
        .ok_or("no peer")?;
    for _ in 0..=BREAKER_MIN_CALLS {
        let call = SuiteSignedCall {
            remote_link_id: link.remote_link_id,
            delivery_id: "breaker",
            timestamp: 0,
            source_app: "alpha",
            secret: b"secret",
            body: b"{}",
            replay: false,
        };
        if let Err(SuitePeerError::Deferred { .. }) = context.peer.deliver(peer, call).await {
            return Ok(());
        }
    }
    Err("the breaker stayed closed".into())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_deferred_probe_stays_due_until_it_reaches_the_peer() -> TestResult {
    let (_db, context, owner) = authorizer_fixture().await?;
    let service = SuiteLinkService::new(Arc::clone(&context));
    let (link, _) = exchange_link(&service, owner, None, None).await?;
    let due = disable(&context, owner, link.id).await?;
    open_breaker(&context, &link).await?;
    let deliveries = SuiteDeliveryService::new(Arc::clone(&context));

    for attempt_at in [due, due + SignedDuration::from_secs(1)] {
        let action = deliveries
            .deliver(delivery(link.id, attempt_at), attempt_at)
            .await?;
        assert!(
            matches!(action, DeliveryAction::Deferred { .. }),
            "{action:?}"
        );
        let (failed_probes, next_probe_at) = probe(&context, owner, link.id).await?;
        assert_eq!(failed_probes, 0, "a deferred probe is not a failed one");
        assert!(
            next_probe_at.is_some_and(|at| at <= attempt_at),
            "the probe is no longer due: {next_probe_at:?}"
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_attempt_that_cannot_open_the_link_secret_keeps_the_probe() -> TestResult {
    let (db, context, owner) = authorizer_fixture().await?;
    let service = SuiteLinkService::new(Arc::clone(&context));
    let (link, _) = exchange_link(&service, owner, None, None).await?;
    let due = disable(&context, owner, link.id).await?;
    sqlx::query("UPDATE suite_links SET secret_ciphertext = '\\x00' WHERE id = $1")
        .bind(link.id)
        .execute(&db.pool)
        .await?;

    let result = SuiteDeliveryService::new(Arc::clone(&context))
        .deliver(delivery(link.id, due), due)
        .await;

    assert!(result.is_err(), "{result:?}");
    assert_eq!(probe(&context, owner, link.id).await?, (0, Some(due)));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn one_worker_claims_a_due_probe_and_a_delivered_probe_heals_the_link() -> TestResult {
    let (db, context, owner) = authorizer_fixture().await?;
    let service = SuiteLinkService::new(Arc::clone(&context));
    let (link, _) = exchange_link(&service, owner, None, None).await?;
    let now = Timestamp::now();
    for _ in 0..SUITE_CIRCUIT_FAILURES {
        context
            .store
            .record_delivery(owner, link.id, DeliveryAction::Retry { after: None }, now)
            .await?;
    }
    let disabled = service.get(owner, link.id).await?;
    assert_eq!(disabled.delivery_health, DeliveryHealth::Disabled);
    let due = disabled.next_probe_at.ok_or("probe scheduled")?;
    assert!(!context.store.claim_probe(owner, link.id, now).await?);

    let mut claims = tokio::task::JoinSet::new();
    for _ in 0..4 {
        let store = Arc::clone(&context.store);
        claims.spawn(async move { store.claim_probe(owner, link.id, due).await });
    }
    let mut won = 0;
    while let Some(claim) = claims.join_next().await {
        won += usize::from(claim??);
    }
    assert_eq!(won, 1);
    let claimed = service.get(owner, link.id).await?;
    assert_eq!(claimed.failed_probes, 1);
    assert_eq!(
        claimed.next_probe_at,
        Some(due + SignedDuration::from_hours(2))
    );
    let stranger = user(&db.pool, "probe-stranger").await?;
    assert_eq!(
        context
            .store
            .claim_probe(stranger, link.id, due)
            .await
            .err(),
        Some(SuiteStoreError::NotFound)
    );

    context
        .store
        .record_delivery(owner, link.id, DeliveryAction::Delivered, due)
        .await?;
    let healed = service.get(owner, link.id).await?;
    assert_eq!(healed.delivery_health, DeliveryHealth::Healthy);
    assert_eq!(
        (
            healed.consecutive_failures,
            healed.next_probe_at,
            healed.failed_probes
        ),
        (0, None, 0)
    );
    Ok(())
}
