use baukit_events::EventEnvelope;

use super::*;

pub struct SuiteDeliveryService<P: SuitePorts> {
    context: Arc<SuiteContext<P>>,
}
impl<P: SuitePorts> SuiteDeliveryService<P> {
    pub fn new(context: Arc<SuiteContext<P>>) -> Self {
        Self { context }
    }
    /// # Errors
    ///
    /// Same as [`Self::deliver_claimed`].
    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn deliver(
        &self,
        job: SuiteDeliverJobV1,
        now: Timestamp,
    ) -> Result<DeliveryAction, SuiteServiceError> {
        self.deliver_claimed(job, now, None).await
    }
    /// # Errors
    ///
    /// `Store` when loading or recording the link fails, `Protocol(Disabled | PeerUnknown)` when the
    /// link's peer is not active in the registry, `Cipher` when the link secret does not decrypt and
    /// `PayloadInvalid` when the envelope does not serialize. Peer failures map to a [`DeliveryAction`].
    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn deliver_claimed(
        &self,
        job: SuiteDeliverJobV1,
        now: Timestamp,
        completion: Option<&DeliveryLease>,
    ) -> Result<DeliveryAction, SuiteServiceError> {
        let link = self.context.store.find_link(job.link_id).await?;
        if let Some(action) = delivery_preflight(link.as_ref(), now) {
            delivery_metric(action);
            return Ok(action);
        }
        let link = link.ok_or(SuiteStoreError::NotFound)?;
        if link.probe_due(now)
            && !self
                .context
                .store
                .claim_probe(link.user_id, link.id, now)
                .await?
        {
            delivery_metric(DeliveryAction::Disabled);
            return Ok(DeliveryAction::Disabled);
        }
        let peer = self.context.active_peer(&link.peer_app)?;
        let secret = self
            .context
            .cipher
            .decrypt(link.id, "link_secret", &link.secret)
            .map_err(|_| SuiteServiceError::Cipher)?;
        let envelope = with_current_traceparent(job.envelope);
        let body = serde_json::to_vec(&envelope).map_err(|_| SuiteServiceError::PayloadInvalid)?;
        let response = self
            .context
            .peer
            .deliver(
                peer,
                SuiteSignedCall {
                    remote_link_id: link.remote_link_id,
                    delivery_id: &envelope.event_id,
                    timestamp: now.as_second(),
                    source_app: &self.context.registry.own().id,
                    secret: &secret,
                    body: &body,
                    replay: job.replay,
                },
            )
            .await;
        let action = peer_action(&response);
        if let DeliveryAction::Deferred { .. } = action {
            delivery_metric(action);
            return Ok(action);
        }
        if action == DeliveryAction::Delivered
            && let Some(lease) = completion
        {
            self.context
                .store
                .complete_delivery(link.user_id, link.id, lease, now)
                .await?;
        } else {
            self.context
                .store
                .record_delivery(link.user_id, link.id, action, now)
                .await?;
        }
        delivery_metric(action);
        Ok(action)
    }
    /// # Errors
    ///
    /// `Store` when loading the link fails, `Protocol(Disabled | PeerUnknown)` when its peer is not
    /// active and `Cipher` when the link secret does not decrypt. Peer failures map to a [`DeliveryAction`].
    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn revoke(
        &self,
        job: SuiteRevokeJobV1,
        now: Timestamp,
    ) -> Result<DeliveryAction, SuiteServiceError> {
        let Some(link) = self.context.store.find_link(job.link_id).await? else {
            return Ok(DeliveryAction::LinkMissing);
        };
        self.revoke_link(&link, now).await
    }
    async fn revoke_link(
        &self,
        link: &SuiteLink,
        now: Timestamp,
    ) -> Result<DeliveryAction, SuiteServiceError> {
        let peer = self.context.active_peer(&link.peer_app)?;
        let secret = self
            .context
            .cipher
            .decrypt(link.id, "link_secret", &link.secret)
            .map_err(|_| SuiteServiceError::Cipher)?;
        let delivery_id = Uuid::now_v7().to_string();
        let response = self
            .context
            .peer
            .revoke(
                peer,
                SuiteSignedCall {
                    remote_link_id: link.remote_link_id,
                    delivery_id: &delivery_id,
                    timestamp: now.as_second(),
                    source_app: &self.context.registry.own().id,
                    secret: &secret,
                    body: b"{}",
                    replay: false,
                },
            )
            .await;
        Ok(peer_action(&response))
    }
    /// # Errors
    ///
    /// `ReplayWindow` when `since` is outside the replay window, `Store(NotFound)` when the owner has
    /// no such link, `LinkRevoked` or `LinkInactive` when the link cannot deliver,
    /// `Protocol(Disabled | PeerUnknown)` for an inactive peer, `Store(ReplayTooSoon)` within the
    /// replay cooldown, and `Store` when the transaction or replay source fails.
    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn replay(
        &self,
        owner: Uuid,
        id: Uuid,
        since: Date,
        now: Timestamp,
    ) -> Result<u64, SuiteServiceError> {
        validate_replay_since(since, now.to_zoned_datetime(jiff::tz::TimeZone::UTC).date())
            .map_err(|_| SuiteServiceError::ReplayWindow {
                earliest: replay_earliest(now),
                latest: now.to_zoned_datetime(jiff::tz::TimeZone::UTC).date(),
            })?;
        let link = self
            .context
            .store
            .find_link_for_owner(id, owner)
            .await?
            .ok_or(SuiteStoreError::NotFound)?;
        ensure_active(&link)?;
        self.context.active_peer(&link.peer_app)?;
        let retry_after = self
            .context
            .store
            .replay_retry_after(owner, id, now)
            .await?;
        if retry_after > 0 {
            return Err(SuiteStoreError::ReplayTooSoon(retry_after).into());
        }
        let mut tx = self.context.store.begin_transaction().await?;
        self.context.store.lock_ingest_user(&mut tx, owner).await?;
        let events = self
            .context
            .replay
            .replay_since(&mut tx, owner, since)
            .await?;
        let count = self
            .context
            .outbox
            .enqueue_replay_in_transaction(&mut tx, owner, id, since, now, &events)
            .await?;
        self.context.store.commit_transaction(tx).await?;
        Ok(count)
    }
    /// # Errors
    ///
    /// `Store(NotFound)` when the owner has no such link, `LinkRevoked` or `LinkInactive` when the
    /// link cannot deliver, `Protocol(Disabled | PeerUnknown)` for an inactive peer, and `Store` when
    /// enqueueing the test event fails.
    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn test(
        &self,
        owner: Uuid,
        id: Uuid,
        now: Timestamp,
    ) -> Result<(), SuiteServiceError> {
        let link = self
            .context
            .store
            .find_link_for_owner(id, owner)
            .await?
            .ok_or(SuiteStoreError::NotFound)?;
        ensure_active(&link)?;
        self.context.active_peer(&link.peer_app)?;
        let mut tx = self.context.store.begin_transaction().await?;
        self.context
            .outbox
            .enqueue_test_in_transaction(
                &mut tx,
                owner,
                id,
                &SuiteEvent::connection_test(Uuid::now_v7(), now),
            )
            .await?;
        self.context.store.commit_transaction(tx).await?;
        Ok(())
    }
    /// # Errors
    ///
    /// `Store` when the cleanup query fails or times out.
    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn cleanup(&self, now: Timestamp) -> Result<SuiteCleanupOutcome, SuiteServiceError> {
        let mut outcome = self.context.store.cleanup(now).await?;
        let resealed = self
            .reseal_legacy_secrets(super::SUITE_RESEAL_BATCH)
            .await?;
        outcome.resealed_secrets = resealed.resealed_secrets;
        outcome.unreadable_secrets = resealed.unreadable_secrets;
        if outcome.unreadable_secrets > 0 {
            tracing::warn!(
                unreadable = outcome.unreadable_secrets,
                "Suite secrets without a record id failed to open and stay v1"
            );
        }
        Ok(outcome)
    }
    /// Seals every v1 link secret and open request secret again as a vault v2 record.
    /// The hourly cleanup runs this; run it by hand until `resealed_secrets` is 0 before
    /// upgrading to a release without the v1 read path.
    ///
    /// # Errors
    ///
    /// `Store` when a query fails. A secret that fails to open is counted in
    /// `unreadable_secrets` and left as it is.
    #[tracing::instrument(skip_all, err(level = "warn"))]
    pub async fn reseal_legacy_secrets(
        &self,
        batch: u32,
    ) -> Result<SuiteCleanupOutcome, SuiteServiceError> {
        Ok(
            reseal::reseal_legacy_secrets(self.context.store.as_ref(), &self.context.cipher, batch)
                .await?,
        )
    }
}
/// The peer links its ingest span to the delivery attempt that sent the event.
fn with_current_traceparent(mut envelope: EventEnvelope) -> EventEnvelope {
    if let Some(traceparent) = baukit_telemetry::TraceContext::capture().traceparent {
        envelope.traceparent = Some(traceparent);
    }
    envelope
}

fn peer_action(response: &Result<SuitePeerResponse, SuitePeerError>) -> DeliveryAction {
    map_delivery_result(match response {
        Ok(r) => DeliveryResult::Http {
            status: r.status,
            retry_after: r.retry_after,
        },
        Err(SuitePeerError::Timeout) => DeliveryResult::Timeout,
        Err(SuitePeerError::Dns) => DeliveryResult::Dns,
        Err(SuitePeerError::Transport) => DeliveryResult::Transport,
        Err(SuitePeerError::Deferred { retry_after }) => DeliveryResult::Deferred {
            retry_after: *retry_after,
        },
        Err(SuitePeerError::Rejected { status, .. }) => DeliveryResult::Http {
            status: *status,
            retry_after: None,
        },
        Err(SuitePeerError::InvalidResponse) => DeliveryResult::Http {
            status: 400,
            retry_after: None,
        },
    })
}

fn ensure_active(link: &SuiteLink) -> Result<(), SuiteServiceError> {
    if link.status == LinkStatus::Revoked {
        return Err(SuiteServiceError::LinkRevoked);
    }
    if link.status != LinkStatus::Active
        || !link.can_enqueue()
        || link.delivery_health == DeliveryHealth::NeedsAttention
    {
        return Err(SuiteServiceError::LinkInactive);
    }
    Ok(())
}

impl<P: SuitePorts> SuiteProfileRevoker for SuiteDeliveryService<P> {
    #[tracing::instrument(skip_all)]
    async fn revoke_before_erasure(&self, links: &[SuiteLink]) {
        for link in links {
            let result = tokio::time::timeout(
                Duration::from_millis(SUITE_ERASURE_REVOKE_TIMEOUT_MILLIS),
                self.revoke_link(link, self.context.clock.now()),
            )
            .await;
            match result {
                Ok(Ok(DeliveryAction::Delivered | DeliveryAction::Revoked)) => {}
                Ok(Ok(action)) => {
                    tracing::warn!(link_id=%link.id, outcome=?action, "Suite erasure revoke was rejected")
                }
                Ok(Err(error)) => {
                    tracing::warn!(link_id=%link.id, code=error.code(), "Suite erasure revoke failed")
                }
                Err(_) => tracing::warn!(link_id=%link.id, "Suite erasure revoke timed out"),
            }
        }
    }
}
