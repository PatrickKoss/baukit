use crate::error_codes::SuiteErrorCode;
use crate::{
    domain::*,
    ports::*,
    services::{SuiteDeliveryRunner, SuiteServiceError},
};
use baukit_jobs::{ClaimedJob, JobCancellation, JobError, JobHandler};
use baukit_runtime::{Panicked, catch_panic};
use jiff::Timestamp;

use std::{pin::pin, sync::Arc};
pub struct SuiteJobHandler<D> {
    service: Arc<D>,
}
impl<D: SuiteDeliveryRunner> SuiteJobHandler<D> {
    pub fn new(service: Arc<D>) -> Self {
        Self { service }
    }
}
impl<D: SuiteDeliveryRunner> JobHandler for SuiteJobHandler<D> {
    fn job_types(&self) -> &'static [&'static str] {
        &SUITE_JOB_TYPES
    }
    #[tracing::instrument(skip_all, err(level = "warn"))]
    fn handle<'a>(
        &'a self,
        job: &'a ClaimedJob,
        cancellation: JobCancellation,
    ) -> impl Future<Output = Result<(), JobError>> + Send {
        Box::pin(async move {
            let lease = DeliveryLease {
                job_id: cancellation.lease().job_id,
                worker_id: cancellation.lease().worker_id.clone(),
                claim: cancellation.lease().claim,
            };
            let action = match job.job_type.as_str() {
                SUITE_EVENTS_DELIVER_JOB_TYPE => {
                    self.service
                        .deliver(
                            serde_json::from_value(job.payload.clone())
                                .map_err(|error| payload_invalid(&error))?,
                            Timestamp::now(),
                            &lease,
                        )
                        .await
                }
                SUITE_LINKS_REVOKE_JOB_TYPE => {
                    self.service
                        .revoke(
                            serde_json::from_value(job.payload.clone())
                                .map_err(|error| payload_invalid(&error))?,
                            Timestamp::now(),
                        )
                        .await
                }
                _ => {
                    return Err(JobError::permanent(
                        SuiteErrorCode::SuiteJobTypeUnsupported.as_str(),
                    ));
                }
            }
            .map_err(|error| service_job_error(&error))?;
            match action {
                DeliveryAction::Retry { after: Some(delay) } => Err(JobError::retryable_after(
                    SuiteErrorCode::SuitePeerUnreachable.as_str(),
                    delay,
                )),
                DeliveryAction::Retry { after: None } => Err(JobError::retryable(
                    SuiteErrorCode::SuitePeerUnreachable.as_str(),
                )),
                DeliveryAction::Deferred { after } => Err(JobError::deferred(
                    SuiteErrorCode::SuitePeerUnreachable.as_str(),
                    after,
                )),
                a if a.permanent_code().is_some() => Err(JobError::permanent(
                    a.permanent_code()
                        .unwrap_or(SuiteErrorCode::SuiteRejected.as_str()),
                )),
                DeliveryAction::Delivered if job.job_type == SUITE_EVENTS_DELIVER_JOB_TYPE => {
                    cancellation.mark_completed_in_transaction();
                    Ok(())
                }
                DeliveryAction::Withheld => {
                    self.service
                        .withhold(&lease, Timestamp::now())
                        .await
                        .map_err(|error| service_job_error(&error))?;
                    cancellation.mark_completed_in_transaction();
                    Ok(())
                }
                _ => Ok(()),
            }
        })
    }
}

fn payload_invalid(error: &serde_json::Error) -> JobError {
    JobError::permanent(SuiteErrorCode::SuitePayloadInvalid.as_str()).log_cause(error)
}

fn service_job_error(error: &SuiteServiceError) -> JobError {
    tracing::warn!(
        code = error.code(),
        error = error.cause_without_values(),
        "Suite job service failed"
    );
    match error {
        SuiteServiceError::Protocol(
            LinkProtocolError::Disabled | LinkProtocolError::PeerUnknown,
        ) => JobError::permanent(SuiteErrorCode::SuiteLinkDisabled.as_str()),
        SuiteServiceError::Cipher
        | SuiteServiceError::PayloadInvalid
        | SuiteServiceError::Store(
            SuiteStoreError::InvalidData(_)
            | SuiteStoreError::PayloadInvalid(_)
            | SuiteStoreError::Refused,
        ) => JobError::permanent(error.code()),
        _ => JobError::retryable(error.code()),
    }
}

/// Runs cleanup on UTC hour boundaries until the shutdown channel closes or becomes true.
/// Storage failures and panics are logged and counted, then retried at the next boundary.
///
/// # Errors
///
/// `Store(InvalidData)` when the hourly interval or the next slot cannot be computed. Cleanup
/// failures do not end the loop.
pub async fn run_hourly_cleanup<D: SuiteDeliveryRunner>(
    service: Arc<D>,
    shutdown: tokio::sync::watch::Receiver<bool>,
) -> Result<(), SuiteServiceError> {
    run_hourly_cleanup_with_clock(service, shutdown, jiff::Timestamp::now).await
}

async fn run_hourly_cleanup_with_clock<D: SuiteDeliveryRunner>(
    service: Arc<D>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
    now: impl Fn() -> jiff::Timestamp,
) -> Result<(), SuiteServiceError> {
    metrics::describe_counter!(
        "suite_cleanup_failures_total",
        "Failed hourly suite cleanup runs"
    );
    metrics::counter!("suite_cleanup_failures_total").increment(0);
    let interval = baukit_jobs::FixedUtcInterval::new(std::time::Duration::from_secs(60 * 60))
        .map_err(|error| SuiteStoreError::InvalidData(error.to_string()))?;
    let mut slot = interval
        .slot_at(now())
        .map_err(|error| SuiteStoreError::InvalidData(error.to_string()))?;
    loop {
        if *shutdown.borrow() {
            return Ok(());
        }
        slot = interval
            .next_slot(slot, now())
            .map_err(|error| SuiteStoreError::InvalidData(error.to_string()))?;
        let wait = std::time::Duration::try_from(slot.starts_at() - now()).unwrap_or_default();
        tokio::select! {
            () = shutdown_requested(&mut shutdown) => { return Ok(()); }
            () = tokio::time::sleep(wait) => {
                match catch_panic(pin!(service.cleanup(now()))).await {
                    Ok(Ok(_)) => continue,
                    Ok(Err(error)) => tracing::warn!(code = error.code(), error = error.cause_without_values(), "Suite cleanup failed; retrying next hour"),
                    Err(Panicked) => tracing::error!("Suite cleanup panicked; retrying next hour"),
                }
                metrics::counter!("suite_cleanup_failures_total").increment(1);
            }
        }
    }
}

async fn shutdown_requested(shutdown: &mut tokio::sync::watch::Receiver<bool>) {
    while !*shutdown.borrow_and_update() {
        if shutdown.changed().await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::SignedDuration;
    struct CleanupMetrics(Arc<std::sync::atomic::AtomicU64>);
    impl metrics::Recorder for CleanupMetrics {
        fn describe_counter(
            &self,
            key: metrics::KeyName,
            unit: Option<metrics::Unit>,
            description: metrics::SharedString,
        ) {
            metrics::NoopRecorder.describe_counter(key, unit, description);
        }
        fn describe_gauge(
            &self,
            key: metrics::KeyName,
            unit: Option<metrics::Unit>,
            description: metrics::SharedString,
        ) {
            metrics::NoopRecorder.describe_gauge(key, unit, description);
        }
        fn describe_histogram(
            &self,
            key: metrics::KeyName,
            unit: Option<metrics::Unit>,
            description: metrics::SharedString,
        ) {
            metrics::NoopRecorder.describe_histogram(key, unit, description);
        }
        fn register_counter(
            &self,
            key: &metrics::Key,
            _: &metrics::Metadata<'_>,
        ) -> metrics::Counter {
            assert_eq!(key.name(), "suite_cleanup_failures_total");
            assert_eq!(key.labels().count(), 0);
            metrics::Counter::from_arc(Arc::clone(&self.0))
        }
        fn register_gauge(
            &self,
            key: &metrics::Key,
            metadata: &metrics::Metadata<'_>,
        ) -> metrics::Gauge {
            metrics::NoopRecorder.register_gauge(key, metadata)
        }
        fn register_histogram(
            &self,
            key: &metrics::Key,
            metadata: &metrics::Metadata<'_>,
        ) -> metrics::Histogram {
            metrics::NoopRecorder.register_histogram(key, metadata)
        }
    }
    struct CleanupRunner(std::sync::atomic::AtomicUsize);
    impl SuiteDeliveryRunner for CleanupRunner {
        async fn deliver(
            &self,
            _: SuiteDeliverJobV1,
            _: jiff::Timestamp,
            _: &DeliveryLease,
        ) -> Result<DeliveryAction, SuiteServiceError> {
            Err(SuiteStoreError::InvalidData("unexpected delivery during cleanup".into()).into())
        }
        async fn revoke(
            &self,
            _: SuiteRevokeJobV1,
            _: jiff::Timestamp,
        ) -> Result<DeliveryAction, SuiteServiceError> {
            Err(SuiteStoreError::InvalidData("unexpected revoke during cleanup".into()).into())
        }
        async fn withhold(
            &self,
            _: &DeliveryLease,
            _: jiff::Timestamp,
        ) -> Result<(), SuiteServiceError> {
            Err(SuiteStoreError::InvalidData("unexpected withhold during cleanup".into()).into())
        }
        async fn cleanup(
            &self,
            _: jiff::Timestamp,
        ) -> Result<SuiteCleanupOutcome, SuiteServiceError> {
            match self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                0 => Err(SuiteStoreError::Storage("cleanup database unavailable".into()).into()),
                1 => panic!("cleanup panics"),
                _ => Ok(SuiteCleanupOutcome::default()),
            }
        }
    }
    #[tokio::test(start_paused = true)]
    async fn cleanup_survives_a_storage_failure_and_a_panic_and_retries_at_the_next_boundary() {
        let failures = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let recorder = CleanupMetrics(Arc::clone(&failures));
        let _guard = metrics::set_default_local_recorder(&recorder);
        let service = Arc::new(CleanupRunner(std::sync::atomic::AtomicUsize::new(0)));
        let (sender, receiver) = tokio::sync::watch::channel(false);
        let started = tokio::time::Instant::now();
        let anchor: jiff::Timestamp = "2026-10-08T12:30:00Z".parse().expect("time");
        let task = tokio::spawn(run_hourly_cleanup_with_clock(
            Arc::<CleanupRunner>::clone(&service),
            receiver,
            move || anchor + SignedDuration::try_from(started.elapsed()).expect("elapsed"),
        ));
        tokio::task::yield_now().await;
        sender.send(false).expect("notification");
        tokio::time::advance(std::time::Duration::from_secs(1799)).await;
        tokio::task::yield_now().await;
        assert_eq!(service.0.load(std::sync::atomic::Ordering::SeqCst), 0);
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        tokio::task::yield_now().await;
        assert!(!task.is_finished());
        assert_eq!(service.0.load(std::sync::atomic::Ordering::SeqCst), 1);
        tokio::time::advance(std::time::Duration::from_secs(3599)).await;
        tokio::task::yield_now().await;
        assert_eq!(service.0.load(std::sync::atomic::Ordering::SeqCst), 1);
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
        tokio::task::yield_now().await;
        assert_eq!(service.0.load(std::sync::atomic::Ordering::SeqCst), 2);
        tokio::time::advance(std::time::Duration::from_secs(3600)).await;
        tokio::task::yield_now().await;
        assert_eq!(service.0.load(std::sync::atomic::Ordering::SeqCst), 3);
        sender.send(true).expect("shutdown");
        task.await.expect("task").expect("shutdown after failures");
        assert_eq!(failures.load(std::sync::atomic::Ordering::SeqCst), 2);
    }
    struct UnreadableCleanup;
    impl SuiteDeliveryRunner for UnreadableCleanup {
        async fn deliver(
            &self,
            _: SuiteDeliverJobV1,
            _: jiff::Timestamp,
            _: &DeliveryLease,
        ) -> Result<DeliveryAction, SuiteServiceError> {
            Err(SuiteServiceError::Unavailable)
        }
        async fn revoke(
            &self,
            _: SuiteRevokeJobV1,
            _: jiff::Timestamp,
        ) -> Result<DeliveryAction, SuiteServiceError> {
            Err(SuiteServiceError::Unavailable)
        }
        async fn withhold(
            &self,
            _: &DeliveryLease,
            _: jiff::Timestamp,
        ) -> Result<(), SuiteServiceError> {
            Err(SuiteServiceError::Unavailable)
        }
        async fn cleanup(
            &self,
            _: jiff::Timestamp,
        ) -> Result<SuiteCleanupOutcome, SuiteServiceError> {
            Err(SuiteStoreError::InvalidData(VALUE.into()).into())
        }
    }
    #[tokio::test(start_paused = true)]
    async fn a_cleanup_that_cannot_read_a_row_is_logged_without_its_text() {
        let (sender, receiver) = tokio::sync::watch::channel(false);
        let anchor: jiff::Timestamp = "2026-10-08T12:30:00Z".parse().expect("time");
        let capture = baukit_test::TraceCapture::install();
        let task = tokio::spawn(run_hourly_cleanup_with_clock(
            Arc::new(UnreadableCleanup),
            receiver,
            move || anchor,
        ));
        tokio::task::yield_now().await;
        tokio::time::advance(std::time::Duration::from_secs(1800)).await;
        tokio::task::yield_now().await;
        sender.send(true).expect("shutdown");
        task.await.expect("task").expect("shutdown after a failure");
        let lines = capture.log_lines();
        assert_eq!(lines.len(), 1, "{lines:#?}");
        let line = lines[0].to_string();
        assert!(line.contains("invalid suite persistence data"), "{line}");
        assert!(!line.contains(VALUE), "{line}");
    }
    #[tokio::test(start_paused = true)]
    async fn cleanup_stops_on_shutdown_or_channel_close_without_accessing_storage() {
        let service = Arc::new(CleanupRunner(std::sync::atomic::AtomicUsize::new(0)));
        let (sender, receiver) = tokio::sync::watch::channel(true);
        run_hourly_cleanup(Arc::<CleanupRunner>::clone(&service), receiver)
            .await
            .expect("already shut down");
        drop(sender);
        let (sender, receiver) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(run_hourly_cleanup(
            Arc::<CleanupRunner>::clone(&service),
            receiver,
        ));
        tokio::task::yield_now().await;
        drop(sender);
        task.await.expect("task").expect("closed channel");
        assert_eq!(service.0.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
    #[test]
    fn storage_retries_but_corruption_and_cipher_errors_are_permanent() {
        let storage =
            service_job_error(&SuiteStoreError::Storage("database unavailable".into()).into());
        assert!(storage.is_retryable());
        assert_eq!(storage.to_string(), "internal_error");
        for error in [
            SuiteServiceError::Cipher,
            SuiteStoreError::InvalidData("corrupt job".into()).into(),
        ] {
            let job_error = service_job_error(&error);
            assert!(!job_error.is_retryable());
            assert_eq!(job_error.to_string(), "internal_error");
        }
        let payload = service_job_error(
            &SuiteStoreError::PayloadInvalid(PayloadError::InvalidPayload("typed payload".into()))
                .into(),
        );
        assert!(!payload.is_retryable());
        assert_eq!(payload.to_string(), "suite_payload_invalid");
        let disabled = service_job_error(&LinkProtocolError::Disabled.into());
        assert!(!disabled.is_retryable());
        assert_eq!(disabled.to_string(), "suite_link_disabled");
        let refused = service_job_error(&SuiteStoreError::Refused.into());
        assert!(!refused.is_retryable());
        assert_eq!(refused.to_string(), "forbidden");
    }

    const VALUE: &str = "a private note";

    #[test]
    fn a_failed_store_call_logs_its_cause_once_and_no_value_of_a_row() {
        let rejected = SuiteStoreError::from(baukit_test::rejected_value_error(VALUE));
        let capture = baukit_test::TraceCapture::install();
        assert!(service_job_error(&rejected.into()).is_retryable());
        baukit_test::assert_failure_logged_once(&capture, VALUE);
    }

    #[test]
    fn stored_data_and_payloads_are_logged_without_their_text() {
        let unreadable = serde_json::from_value::<SuiteDeliverJobV1>(VALUE.into())
            .expect_err("a string is no delivery");
        assert!(unreadable.to_string().contains(VALUE));
        let capture = baukit_test::TraceCapture::install();
        for error in [
            SuiteStoreError::InvalidData(VALUE.into()),
            SuiteStoreError::PayloadInvalid(PayloadError::InvalidPayload(VALUE.into())),
        ] {
            assert!(!service_job_error(&error.into()).is_retryable());
        }
        assert!(!payload_invalid(&unreadable).is_retryable());
        let lines = capture.log_lines();
        assert_eq!(lines.len(), 3, "{lines:#?}");
        for (line, cause) in lines.iter().map(ToString::to_string).zip([
            "invalid suite persistence data",
            "invalid_payload",
            "does not match the expected type",
        ]) {
            assert!(line.contains(cause), "{line}");
            assert!(!line.contains(VALUE), "{line}");
        }
    }
}
