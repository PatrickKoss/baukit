use jiff_sqlx::ToSqlx;
use std::sync::Arc;

use crate::domain::*;
use crate::metric_names::SUITE_EMISSION_SKIPPED_TOTAL;
use crate::ports::*;
use baukit_core::clock::{Clock, SystemClock};
use baukit_jobs::{NewJob, PostgresJobStore};
use jiff::{SignedDuration, Timestamp, civil::Date};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::{invalid, lend, replay_retry_after, rows::LinkRow, storage, take_back};

#[derive(Clone, Copy, Eq, PartialEq)]
enum EmissionKind {
    Live,
    Replay,
    Test,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EmissionSkipReason {
    Invalid,
    Timeout,
    Storage,
}
impl EmissionSkipReason {
    fn from_error(error: &SuiteStoreError) -> Self {
        match error {
            SuiteStoreError::InvalidData(_) | SuiteStoreError::PayloadInvalid(_) => Self::Invalid,
            SuiteStoreError::Timeout => Self::Timeout,
            _ => Self::Storage,
        }
    }
    fn as_str(self) -> &'static str {
        match self {
            Self::Invalid => "invalid",
            Self::Timeout => "timeout",
            Self::Storage => "storage",
        }
    }
    fn code(self) -> &'static str {
        match self {
            Self::Invalid => "suite_payload_invalid",
            Self::Timeout => "suite_emission_timeout",
            Self::Storage => "suite_emission_storage_failed",
        }
    }
}

/// Enqueues the revoke that tells the peer of link `id`, once per link.
pub(super) async fn enqueue_revoke(
    jobs: &PostgresJobStore,
    tx: &mut PgConnection,
    id: Uuid,
    now: Timestamp,
) -> Result<(), SuiteStoreError> {
    let job = NewJob::new_at(
        SUITE_LINKS_REVOKE_JOB_TYPE,
        serde_json::to_value(SuiteRevokeJobV1::new(id)).map_err(invalid)?,
        SUITE_MAX_ATTEMPTS,
        now,
    )
    .idempotency_key(id.to_string());
    jobs.enqueue_in_transaction(tx, job)
        .await
        .map_err(storage)?;
    Ok(())
}

#[derive(Debug, thiserror::Error)]
#[error("suite emission failed for {event_type}")]
pub struct SuiteEmissionError {
    event_type: String,
    #[source]
    error: SuiteStoreError,
}
impl SuiteEmissionError {
    fn new(event_type: &str, error: SuiteStoreError) -> Self {
        Self {
            event_type: event_type.to_owned(),
            error,
        }
    }
}

fn record_emission_skip(event_type: &str, error: &SuiteStoreError, kind: EmissionKind) {
    let reason = EmissionSkipReason::from_error(error);
    tracing::warn!(
        event_type,
        code = reason.code(),
        reason = reason.as_str(),
        error = error.cause_without_values(),
        "Skipping suite emission"
    );
    if kind == EmissionKind::Live {
        metrics::counter!(SUITE_EMISSION_SKIPPED_TOTAL, "reason" => reason.as_str()).increment(1);
    }
}

pub struct PostgresSuiteEventOutbox<I, C = SystemClock> {
    catalog: Arc<PayloadCatalog>,
    clock: C,
    identities: Arc<I>,
    jobs: PostgresJobStore,
    registry: Arc<PeerRegistry>,
    share_xp: bool,
}
impl<I, C: Clone> Clone for PostgresSuiteEventOutbox<I, C> {
    fn clone(&self) -> Self {
        Self {
            catalog: Arc::clone(&self.catalog),
            clock: self.clock.clone(),
            identities: Arc::clone(&self.identities),
            jobs: self.jobs.clone(),
            registry: Arc::clone(&self.registry),
            share_xp: self.share_xp,
        }
    }
}
impl<I: SuiteIdentitySource> PostgresSuiteEventOutbox<I> {
    pub fn new(
        pool: PgPool,
        registry: Arc<PeerRegistry>,
        catalog: Arc<PayloadCatalog>,
        identities: Arc<I>,
        share_xp: bool,
    ) -> Self {
        metrics::describe_counter!(
            SUITE_EMISSION_SKIPPED_TOTAL,
            "Suite emissions skipped by reason"
        );
        for reason in [
            EmissionSkipReason::Invalid,
            EmissionSkipReason::Timeout,
            EmissionSkipReason::Storage,
        ] {
            metrics::counter!(SUITE_EMISSION_SKIPPED_TOTAL, "reason" => reason.as_str())
                .increment(0);
        }
        Self {
            jobs: PostgresJobStore::new(pool),
            clock: SystemClock,
            catalog,
            identities,
            registry,
            share_xp,
        }
    }
}
impl<I: SuiteIdentitySource, C: Clock> PostgresSuiteEventOutbox<I, C> {
    /// Reads job schedules and probe due times from `clock`.
    #[must_use]
    pub fn with_clock<D: Clock>(self, clock: D) -> PostgresSuiteEventOutbox<I, D> {
        PostgresSuiteEventOutbox {
            catalog: self.catalog,
            clock,
            identities: self.identities,
            jobs: self.jobs,
            registry: self.registry,
            share_xp: self.share_xp,
        }
    }
    pub fn enabled(&self) -> bool {
        !self.registry.standalone()
    }
    async fn identity(
        &self,
        tx: &mut PgConnection,
        owner: Uuid,
    ) -> Result<SuiteIdentity, SuiteStoreError> {
        lend(tx).await?;
        let identity = self.identities.identity_in_transaction(tx, owner).await?;
        take_back(tx, "SuiteIdentitySource::identity_in_transaction").await?;
        Ok(identity)
    }
    async fn enqueue_for_link(
        &self,
        tx: &mut PgConnection,
        link: &SuiteLink,
        events: &[SuiteEvent],
        replay: Option<Timestamp>,
        test: bool,
    ) -> Result<u64, SuiteEmissionError> {
        let admitted = link.can_enqueue() || link.probe_due(self.clock.now());
        if !admitted || self.registry.active_peer(&link.peer_app).is_none() {
            return Ok(0);
        }
        let mut count = 0;
        let mut known_identity = None;
        let kind = if test {
            EmissionKind::Test
        } else if replay.is_some() {
            EmissionKind::Replay
        } else {
            EmissionKind::Live
        };
        for event in events {
            if !test && !link.sends.contains(&event.event_type) {
                continue;
            }
            if let Err(error) = self
                .catalog
                .validate(&event.event_type, event.payload.clone())
            {
                record_emission_skip(&event.event_type, &error.into(), kind);
                continue;
            }
            let identity = match &known_identity {
                Some(identity) => identity,
                None => known_identity.insert(
                    self.identity(tx, link.user_id)
                        .await
                        .map_err(|error| SuiteEmissionError::new(&event.event_type, error))?,
                ),
            };
            let envelope = event.envelope_for_link(
                &identity.subject,
                self.registry.own().id.as_str(),
                self.share_xp,
                link.share_xp,
            );
            let key = match replay {
                Some(started_at) => {
                    format!("{}:{}:replay:{started_at}", envelope.event_id, link.id)
                }
                None => format!("{}:{}", envelope.event_id, link.id),
            };
            let job = delivery_job(
                self.clock.now(),
                &link.peer_app,
                serde_json::to_value(SuiteDeliverJobV1::new(link.id, envelope, replay.is_some()))
                    .map_err(|error| SuiteEmissionError::new(&event.event_type, invalid(error)))?,
                key,
            );
            count += u64::from(
                self.jobs
                    .enqueue_in_transaction(tx, job)
                    .await
                    .map_err(|error| SuiteEmissionError::new(&event.event_type, storage(error)))?
                    .created,
            );
        }
        Ok(count)
    }
    async fn enqueue_events(
        &self,
        tx: &mut PgConnection,
        owner: Uuid,
        events: &[SuiteEvent],
    ) -> Result<u64, SuiteEmissionError> {
        let Some(first) = events.first().filter(|_| !self.registry.standalone()) else {
            return Ok(0);
        };
        if !super::try_lock_owner(tx, owner)
            .await
            .map_err(|error| SuiteEmissionError::new(&first.event_type, error))?
        {
            return Err(SuiteEmissionError::new(
                &first.event_type,
                SuiteStoreError::Timeout,
            ));
        }
        let links = sqlx::query_as::<_, LinkRow>(
            r#"SELECT id, user_id, peer_app, role, remote_link_id, remote_subject,
            remote_display_name, suite_subject, status, secret_ciphertext, secret_nonce,
            secret_ring, secret_key_version, secret_record_id, sends, receives, share_xp, reward_mode, delivery_health,
            consecutive_failures, next_probe_at, failed_probes, last_delivery_at, last_failure_at, last_failure_code,
            last_received_at, created_at, updated_at, revoked_at
            FROM suite_links
            WHERE user_id=$1
            AND status='active'
            AND (delivery_health<>'disabled' OR next_probe_at<=$2)
            ORDER BY id"#,
        )
        .bind(owner)
        .bind(self.clock.now().to_sqlx())
        .fetch_all(&mut *tx)
        .await
        .map_err(|error| SuiteEmissionError::new("unknown", storage(error)))?;
        let mut count = 0;
        for row in links {
            count += self
                .enqueue_for_link(
                    tx,
                    &row.try_into()
                        .map_err(|error| SuiteEmissionError::new("unknown", error))?,
                    events,
                    None,
                    false,
                )
                .await?;
        }
        Ok(count)
    }
}
fn delivery_job(
    now: Timestamp,
    peer_app: &str,
    payload: serde_json::Value,
    idempotency_key: String,
) -> NewJob {
    NewJob::new_at(
        SUITE_EVENTS_DELIVER_JOB_TYPE,
        payload,
        SUITE_MAX_ATTEMPTS,
        now,
    )
    .idempotency_key(idempotency_key)
    .concurrency_key(suite_delivery_concurrency_key(peer_app))
}
impl<I: SuiteIdentitySource, C: Clock> SuiteEventOutbox for PostgresSuiteEventOutbox<I, C> {
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn lock_owner_in_transaction(
        &self,
        tx: &mut PgConnection,
        owner: Uuid,
    ) -> Result<(), SuiteStoreError> {
        if self.registry.standalone() {
            return Ok(());
        }
        super::lock_owner(tx, owner).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn enqueue_in_transaction(
        &self,
        tx: &mut PgConnection,
        owner: Uuid,
        events: &[SuiteEvent],
    ) -> Result<u64, SuiteStoreError> {
        self.enqueue_events(tx, owner, events)
            .await
            .map_err(|error| {
                record_emission_skip(&error.event_type, &error.error, EmissionKind::Live);
                error.error
            })
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn enqueue_revoke_in_transaction(
        &self,
        tx: &mut PgConnection,
        id: Uuid,
    ) -> Result<(), SuiteStoreError> {
        enqueue_revoke(&self.jobs, tx, id, self.clock.now()).await
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn enqueue_replay_in_transaction(
        &self,
        tx: &mut PgConnection,
        owner: Uuid,
        id: Uuid,
        since: Date,
        now: Timestamp,
        events: &[SuiteEvent],
    ) -> Result<u64, SuiteStoreError> {
        validate_replay_since(since, now.to_zoned_datetime(jiff::tz::TimeZone::UTC).date())
            .map_err(invalid)?;
        super::lock_owner(tx, owner).await?;
        let link: SuiteLink = sqlx::query_as::<_, LinkRow>(
            r#"SELECT id, user_id, peer_app, role, remote_link_id, remote_subject,
            remote_display_name, suite_subject, status, secret_ciphertext, secret_nonce,
            secret_ring, secret_key_version, secret_record_id, sends, receives, share_xp, reward_mode, delivery_health,
            consecutive_failures, next_probe_at, failed_probes, last_delivery_at, last_failure_at, last_failure_code,
            last_received_at, created_at, updated_at, revoked_at
            FROM suite_links
            WHERE id=$1
            AND user_id=$2 FOR UPDATE"#,
        )
        .bind(id)
        .bind(owner)
        .fetch_optional(&mut *tx)
        .await
        .map_err(storage)?
        .ok_or(SuiteStoreError::NotFound)?
        .try_into()?;
        ensure_active(&link)?;
        let changed = sqlx::query(
            r#"UPDATE suite_links SET last_replay_at=$2 WHERE id=$1 AND user_id=$4
            AND (last_replay_at IS NULL
            OR last_replay_at<=$3)"#,
        )
        .bind(id)
        .bind(now.to_sqlx())
        .bind((now - SignedDuration::from_secs(SUITE_REPLAY_INTERVAL_SECONDS)).to_sqlx())
        .bind(owner)
        .execute(&mut *tx)
        .await
        .map_err(storage)?
        .rows_affected();
        if changed != 1 {
            let last = sqlx::query_scalar::<_, Option<jiff_sqlx::Timestamp>>(
                r#"SELECT last_replay_at FROM suite_links WHERE id=$1 AND user_id=$2"#,
            )
            .bind(id)
            .bind(owner)
            .fetch_one(&mut *tx)
            .await
            .map_err(storage)?
            .ok_or_else(|| invalid("replay time is missing"))?
            .to_jiff();
            return Err(SuiteStoreError::ReplayTooSoon(replay_retry_after(
                Some(last),
                now,
            )));
        }
        self.enqueue_for_link(tx, &link, events, Some(now), false)
            .await
            .map_err(|error| error.error)
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn enqueue_test_in_transaction(
        &self,
        tx: &mut PgConnection,
        owner: Uuid,
        id: Uuid,
        event: &SuiteEvent,
    ) -> Result<(), SuiteStoreError> {
        super::lock_owner(tx, owner).await?;
        let link: SuiteLink = sqlx::query_as::<_, LinkRow>(r#"SELECT id, user_id, peer_app, role, remote_link_id, remote_subject,
            remote_display_name, suite_subject, status, secret_ciphertext, secret_nonce,
            secret_ring, secret_key_version, secret_record_id, sends, receives, share_xp, reward_mode, delivery_health,
            consecutive_failures, next_probe_at, failed_probes, last_delivery_at, last_failure_at, last_failure_code,
            last_received_at, created_at, updated_at, revoked_at FROM suite_links WHERE id=$1 AND user_id=$2 FOR UPDATE"#)
.bind(id)
.bind(owner)
        .fetch_optional(&mut *tx)
        .await
        .map_err(storage)?
        .ok_or(SuiteStoreError::NotFound)?
        .try_into()?;
        ensure_active(&link)?;
        if self.registry.active_peer(&link.peer_app).is_none() {
            return Err(SuiteStoreError::LinkInactive);
        }
        self.enqueue_for_link(tx, &link, std::slice::from_ref(event), None, true)
            .await
            .map_err(|error| error.error)?;
        Ok(())
    }
}
fn ensure_active(link: &SuiteLink) -> Result<(), SuiteStoreError> {
    if link.status == LinkStatus::Revoked {
        return Err(SuiteStoreError::LinkRevoked);
    }
    if !link.can_enqueue() || link.status != LinkStatus::Active {
        return Err(SuiteStoreError::LinkInactive);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use baukit_jobs::StoreError;
    use baukit_test::{TraceCapture, assert_failure_logged_once, rejected_value_error};

    const VALUE: &str = "a private note";

    #[test]
    fn delivery_jobs_are_keyed_by_peer_app() {
        let job = delivery_job(
            jiff::Timestamp::UNIX_EPOCH,
            "beta",
            serde_json::json!({}),
            "event:link".to_owned(),
        );

        assert_eq!(job.job_type, SUITE_EVENTS_DELIVER_JOB_TYPE);
        assert_eq!(job.concurrency_key.as_deref(), Some("suite-peer:beta"));
        assert_eq!(job.idempotency_key.as_deref(), Some("event:link"));
    }

    #[test]
    fn a_skipped_emission_logs_the_cause_of_the_database_and_no_value_of_a_row() {
        let capture = TraceCapture::install();
        let error = storage(rejected_value_error(VALUE));
        record_emission_skip("activity.logged", &error, EmissionKind::Replay);
        assert_failure_logged_once(&capture, VALUE);
    }

    #[test]
    fn a_skipped_payload_is_logged_with_its_kind_and_without_its_text() {
        let capture = TraceCapture::install();
        let error = PayloadError::InvalidPayload(VALUE.to_owned()).into();
        record_emission_skip("activity.logged", &error, EmissionKind::Replay);
        let lines = capture.log_lines();
        assert_eq!(lines.len(), 1, "{lines:#?}");
        let line = lines[0].to_string();
        assert!(line.contains(r#""reason":"invalid""#), "{line}");
        assert!(
            line.contains("suite payload is invalid: invalid_payload"),
            "{line}"
        );
        assert!(!line.contains(VALUE), "{line}");
    }

    #[test]
    fn a_job_row_that_does_not_parse_is_invalid_data_without_its_text() {
        for unreadable in [
            StoreError::InvalidData(VALUE.to_owned()),
            StoreError::Database(sqlx::Error::Decode(VALUE.into())),
        ] {
            let error = storage(unreadable);
            assert!(matches!(error, SuiteStoreError::InvalidData(_)), "{error}");
            assert!(!format!("{error} {error:?}").contains(VALUE), "{error:?}");
        }
    }
}
