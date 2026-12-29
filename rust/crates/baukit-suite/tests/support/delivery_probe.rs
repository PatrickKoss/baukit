use super::*;

#[cfg(feature = "trace-validation")]
mod delivery_trace;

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

/// Delivers to a disabled link whose probe was claimed at `claimed_at` and has no result: first
/// while the call could still be on its way, then after the wait.
async fn deliver_after_an_unfinished_probe(
    context: &Arc<SuiteContext>,
    link: Uuid,
    claimed_at: Timestamp,
) -> Result<DeliveryAction, Box<dyn Error>> {
    let deliveries = SuiteDeliveryService::new(Arc::clone(context));
    let retried_at = claimed_at + SignedDuration::from_secs(60);
    let action = deliveries
        .deliver(delivery(link, retried_at), retried_at)
        .await?;
    let DeliveryAction::Deferred { after } = action else {
        return Err(format!("the retry ended as {action:?}").into());
    };
    let resumed_at = retried_at + SignedDuration::try_from(after)?;
    assert!(resumed_at <= claimed_at + SignedDuration::from_mins(6));
    Ok(deliveries
        .deliver(delivery(link, resumed_at), resumed_at)
        .await?)
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_event_survives_a_process_that_stops_during_its_probe() -> TestResult {
    let (_db, context, owner) = authorizer_fixture().await?;
    let service = SuiteLinkService::new(Arc::clone(&context));
    let (link, _) = exchange_link(&service, owner, None, None).await?;
    let due = disable(&context, owner, link.id).await?;
    assert!(context.store.claim_probe(owner, link.id, due).await?);

    let action = deliver_after_an_unfinished_probe(&context, link.id, due).await?;

    assert!(matches!(action, DeliveryAction::Retry { .. }), "{action:?}");
    let (failed_probes, next_probe_at) = probe(&context, owner, link.id).await?;
    assert_eq!(failed_probes, 2);
    let next_probe_at = next_probe_at.ok_or("no probe")?;
    let failed_at = next_probe_at - SignedDuration::from_hours(4);
    let after_failure = SuiteDeliveryService::new(Arc::clone(&context))
        .deliver(delivery(link.id, failed_at), failed_at)
        .await?;
    assert_eq!(
        after_failure,
        DeliveryAction::Disabled,
        "the probe has failed"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_event_survives_a_deferral_that_cannot_be_stored() -> TestResult {
    let (db, context, owner) = authorizer_fixture().await?;
    let service = SuiteLinkService::new(Arc::clone(&context));
    let (link, _) = exchange_link(&service, owner, None, None).await?;
    let due = disable(&context, owner, link.id).await?;
    open_breaker(&context, &link).await?;
    sqlx::raw_sql(
        "CREATE FUNCTION refuse_release() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'storage is down'; END $$; \
         CREATE TRIGGER refuse_release BEFORE UPDATE ON suite_links FOR EACH ROW \
         WHEN (NEW.failed_probes < OLD.failed_probes) EXECUTE FUNCTION refuse_release();",
    )
    .execute(&db.pool)
    .await?;
    let interrupted = SuiteDeliveryService::new(Arc::clone(&context))
        .deliver(delivery(link.id, due), due)
        .await;
    assert!(interrupted.is_err(), "{interrupted:?}");
    sqlx::raw_sql("DROP TRIGGER refuse_release ON suite_links;")
        .execute(&db.pool)
        .await?;

    let action = deliver_after_an_unfinished_probe(&context, link.id, due).await?;

    assert!(
        matches!(action, DeliveryAction::Deferred { .. }),
        "{action:?}"
    );
    let (_, next_probe_at) = probe(&context, owner, link.id).await?;
    assert!(
        next_probe_at.is_some_and(|at| at <= due + SignedDuration::from_mins(6)),
        "the probe is no longer due: {next_probe_at:?}"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn events_wait_for_the_result_of_a_probe_on_its_way() -> TestResult {
    let (_db, context, owner) = authorizer_fixture().await?;
    let service = SuiteLinkService::new(Arc::clone(&context));
    let (link, _) = exchange_link(&service, owner, None, None).await?;
    let due = disable(&context, owner, link.id).await?;
    assert!(context.store.claim_probe(owner, link.id, due).await?);
    let deliveries = SuiteDeliveryService::new(Arc::clone(&context));

    let waiting = deliveries.deliver(delivery(link.id, due), due).await?;
    assert!(
        matches!(waiting, DeliveryAction::Deferred { .. }),
        "{waiting:?}"
    );
    context
        .store
        .record_delivery(owner, link.id, DeliveryAction::Retry { after: None }, due)
        .await?;
    let refused = deliveries.deliver(delivery(link.id, due), due).await?;
    assert_eq!(refused, DeliveryAction::Disabled);
    Ok(())
}

/// The context of an app instance whose peer answers again and adds the delivery ids to `received`.
fn context_with_answering_peer(
    context: &Arc<SuiteContext>,
    received: &Arc<Mutex<Vec<String>>>,
) -> Result<Arc<SuiteContext>, SuitePeerError> {
    let log = Arc::clone(received);
    let router = Router::new().route(
        "/suite/inbound/{link_id}",
        axum::routing::post(move |headers: axum::http::HeaderMap| {
            let id = headers["x-suite-delivery-id"].to_str().map(str::to_owned);
            log.lock().expect("deliveries").extend(id);
            async { StatusCode::NO_CONTENT }
        }),
    );
    let peer = baukit_test::suite::InProcessSuitePeer::new();
    peer.mount(router)?;
    let mut context = (**context).clone();
    context.peer = Arc::new(TestPeer::InProcess(Arc::new(peer)));
    Ok(Arc::new(context))
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn an_older_attempt_waits_after_a_deferred_probe_and_reaches_the_peer() -> TestResult {
    let (_db, context, owner) = authorizer_fixture().await?;
    let service = SuiteLinkService::new(Arc::clone(&context));
    let (link, _) = exchange_link(&service, owner, None, None).await?;
    let due = disable(&context, owner, link.id).await?;
    open_breaker(&context, &link).await?;
    let older = due + SignedDuration::from_secs(10);
    let newer = older + SignedDuration::from_millis(1);
    let waiting = delivery(link.id, older);
    let event_id = waiting.envelope.event_id.clone();
    let deliveries = SuiteDeliveryService::new(Arc::clone(&context));

    let probe_action = deliveries.deliver(delivery(link.id, newer), newer).await?;
    assert!(
        matches!(probe_action, DeliveryAction::Deferred { .. }),
        "{probe_action:?}"
    );
    let action = deliveries.deliver(waiting.clone(), older).await?;
    let DeliveryAction::Deferred { after } = action else {
        return Err(format!("the older attempt ended as {action:?}").into());
    };

    let received = Arc::default();
    let context = context_with_answering_peer(&context, &received)?;
    let resumed_at = older + SignedDuration::try_from(after)?;
    let action = SuiteDeliveryService::new(Arc::clone(&context))
        .deliver(waiting, resumed_at)
        .await?;
    assert_eq!(action, DeliveryAction::Delivered);
    assert_eq!(*received.lock().expect("deliveries"), [event_id]);
    let healed = service.get(owner, link.id).await?;
    assert_eq!(healed.delivery_health, DeliveryHealth::Healthy);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_late_result_of_an_older_call_does_not_start_another_probe() -> TestResult {
    let (_db, context, owner) = authorizer_fixture().await?;
    let service = SuiteLinkService::new(Arc::clone(&context));
    let (link, _) = exchange_link(&service, owner, None, None).await?;
    let due = disable(&context, owner, link.id).await?;
    assert!(context.store.claim_probe(owner, link.id, due).await?);
    let older = due - SignedDuration::from_mins(1);
    for failed_at in [due, older] {
        context
            .store
            .record_delivery(
                owner,
                link.id,
                DeliveryAction::Retry { after: None },
                failed_at,
            )
            .await?;
    }

    let after_the_wait = due + SignedDuration::from_mins(6);
    let action = SuiteDeliveryService::new(Arc::clone(&context))
        .deliver(delivery(link.id, after_the_wait), after_the_wait)
        .await?;

    assert_eq!(action, DeliveryAction::Disabled);
    let stored = service.get(owner, link.id).await?;
    assert_eq!(stored.last_failure_at, Some(due));
    assert_eq!(stored.failed_probes, 1);
    Ok(())
}
