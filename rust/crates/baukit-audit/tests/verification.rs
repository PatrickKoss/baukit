//! Verification while other writers append to the log or apply retention to it.
use std::{
    error::Error,
    future::Future,
    num::NonZeroU32,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use baukit_audit::{
    Actor, AuditChain, AuditError, AuditEvent, AuditLog, AuditMaintenanceJob,
    BROKEN_TENANTS_METRIC, BillingChange, BillingReference, ChainBreak, ChainHead,
    ChainVerification, ChainVerifier, Code, ConsentChange, DataClass, LAST_VERIFIED_METRIC,
    LoginMethod, MAINTENANCE_JOB_TYPE, MemoryAuditLog, Outcome, RetentionBatch, RetentionCursor,
    RetentionPolicy, StoredEntry, SubjectRef, TenantId, TenantVerification, purges,
};
use baukit_core::maintenance::{PURGE_BATCH, PurgeBatch, PurgeError, Purges};
use baukit_jobs::{
    JobCancellation, JobError, JobHandler, JobLease, JobStore, MemoryJobStore, PostgresJobStore,
};
use baukit_telemetry::metrics;
use baukit_test::{TraceCapture, assert_failure_logged_once};
use jiff::{SignedDuration, Timestamp};
use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use uuid::Uuid;

const START_SECOND: i64 = 1_800_000_000;
/// More than one page of the walk.
const MANY: u64 = 700;
const LEASE: Duration = Duration::from_secs(60);

type TestError = Box<dyn Error + Send + Sync>;
type Change = Box<dyn FnOnce(MemoryAuditLog) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send>;
type Edit = fn(Vec<StoredEntry>) -> Vec<StoredEntry>;
type Failure = fn() -> AuditError;
type UnreadableTenant = (&'static str, Failure);

/// A log that another writer changes right before one of the reads of the main chain, and that returns
/// edited entries.
#[derive(Clone)]
struct BusyLog {
    log: MemoryAuditLog,
    reads: Arc<AtomicUsize>,
    change: Arc<Mutex<Option<(usize, Change)>>>,
    edit: Edit,
    head: Option<ChainHead>,
    unreadable: Option<UnreadableTenant>,
    listing: Option<Failure>,
    retention: Option<Failure>,
}

impl BusyLog {
    fn new(log: &MemoryAuditLog, edit: Edit) -> Self {
        Self {
            log: log.clone(),
            reads: Arc::default(),
            change: Arc::default(),
            edit,
            head: None,
            unreadable: None,
            listing: None,
            retention: None,
        }
    }

    fn with_head(mut self, head: ChainHead) -> Self {
        self.head = Some(head);
        self
    }

    fn unreadable(self, tenant: &'static str) -> Self {
        self.failing(tenant, || AuditError::Corrupt("unreadable row"))
    }

    fn failing(mut self, tenant: &'static str, error: Failure) -> Self {
        self.unreadable = Some((tenant, error));
        self
    }

    fn before_read(self, read: usize, change: Change) -> Self {
        if let Ok(mut slot) = self.change.lock() {
            *slot = Some((read, change));
        }
        self
    }

    async fn read(&self, chain: AuditChain) {
        if chain != AuditChain::Main {
            return;
        }
        let read = self.reads.fetch_add(1, Ordering::SeqCst);
        let due = self.change.lock().ok().and_then(|mut slot| {
            slot.take_if(|(at, _)| *at == read)
                .map(|(_, change)| change)
        });
        if let Some(change) = due {
            change(self.log.clone()).await;
        }
    }

    async fn verify(self) -> Result<TenantVerification, AuditError> {
        ChainVerification::new(self).verify_tenant(&tenant()?).await
    }
}

impl AuditLog for BusyLog {
    async fn append(
        &self,
        tenant: &TenantId,
        event: &AuditEvent,
        occurred_at: Timestamp,
    ) -> Result<StoredEntry, AuditError> {
        self.log.append(tenant, event, occurred_at).await
    }

    async fn entries(
        &self,
        tenant: &TenantId,
        chain: AuditChain,
        after_seq: u64,
        limit: u32,
    ) -> Result<Vec<StoredEntry>, AuditError> {
        self.read(chain).await;
        if let Some((_, error)) = self.unreadable.filter(|(name, _)| *name == tenant.as_str()) {
            return Err(error());
        }
        let page = self.log.entries(tenant, chain, after_seq, limit).await?;
        Ok((self.edit)(page))
    }

    async fn head(
        &self,
        tenant: &TenantId,
        chain: AuditChain,
    ) -> Result<Option<ChainHead>, AuditError> {
        self.read(chain).await;
        match &self.head {
            Some(head) if chain == AuditChain::Main => Ok(Some(head.clone())),
            _ => self.log.head(tenant, chain).await,
        }
    }

    async fn tenants(
        &self,
        after: Option<&TenantId>,
        limit: u32,
    ) -> Result<Vec<TenantId>, AuditError> {
        match self.listing {
            Some(error) => Err(error()),
            None => self.log.tenants(after, limit).await,
        }
    }

    async fn pseudonym(
        &self,
        tenant: &TenantId,
        external_id: &str,
    ) -> Result<SubjectRef, AuditError> {
        self.log.pseudonym(tenant, external_id).await
    }

    async fn forget_subject(
        &self,
        tenant: &TenantId,
        external_id: &str,
    ) -> Result<bool, AuditError> {
        self.log.forget_subject(tenant, external_id).await
    }

    async fn retain_batch(
        &self,
        tenant: &TenantId,
        policy: &RetentionPolicy,
        now: Timestamp,
        from: RetentionCursor,
        limit: NonZeroU32,
    ) -> Result<RetentionBatch, AuditError> {
        match self.retention {
            Some(error) => Err(error()),
            None => {
                self.log
                    .retain_batch(tenant, policy, now, from, limit)
                    .await
            }
        }
    }
}

const FIRST_PAGE: usize = 1;
const SECOND_PAGE: usize = 2;

const TENANT: &str = "tenant-a";
const OTHER_TENANT: &str = "tenant-b";

fn tenant() -> Result<TenantId, AuditError> {
    TenantId::new(TENANT)
}

const RETENTION: SignedDuration = SignedDuration::from_hours(24 * 400);

/// Entry `seq` is written `seq` hours after the start.
fn written(seq: u64) -> Result<Timestamp, jiff::Error> {
    Timestamp::from_second(START_SECOND)?
        .checked_add(SignedDuration::from_hours(i64::try_from(seq).unwrap_or(0)))
}

/// A time at which `expired` entries are past their retention.
fn expiring(expired: u64) -> Result<Timestamp, TestError> {
    let first_kept = written(expired + 1)?;
    Ok(first_kept.checked_add(RETENTION)?)
}

async fn append(log: &MemoryAuditLog, first: u64, last: u64) -> Result<(), TestError> {
    append_to(log, TENANT, first, last).await
}

async fn append_to(
    log: &MemoryAuditLog,
    tenant: &str,
    first: u64,
    last: u64,
) -> Result<(), TestError> {
    let tenant = TenantId::new(tenant)?;
    for seq in first..=last {
        let event = AuditEvent::Login {
            subject: SubjectRef::from_uuid(Uuid::from_u128(1)),
            method: LoginMethod::Oidc,
            outcome: Outcome::Succeeded,
        };
        log.append(&tenant, &event, written(seq)?).await?;
    }
    Ok(())
}

async fn append_purchase(log: &MemoryAuditLog, seq: u64) -> Result<(), TestError> {
    let subject = SubjectRef::from_uuid(Uuid::from_u128(1));
    let event = AuditEvent::BillingChanged {
        subject,
        change: BillingChange::Purchased,
        reference: BillingReference::new("INV-1")?,
    };
    log.append(&tenant()?, &event, written(seq)?).await?;
    Ok(())
}

async fn append_consent(log: &MemoryAuditLog, purpose: &str, seq: u64) -> Result<(), TestError> {
    let event = AuditEvent::ConsentChanged {
        subject: SubjectRef::from_uuid(Uuid::from_u128(1)),
        purpose: Code::new(purpose)?,
        policy_version: Code::new("v1")?,
        change: ConsentChange::Granted,
        given_at: None,
    };
    log.append(&tenant()?, &event, written(seq)?).await?;
    Ok(())
}

async fn rows(log: &MemoryAuditLog, tenant: &str) -> Result<usize, AuditError> {
    let all = log
        .entries(&TenantId::new(tenant)?, AuditChain::Main, 0, u32::MAX)
        .await?;
    Ok(all.len())
}

async fn one_batch(purges: &Purges, now: Timestamp) -> Result<PurgeBatch, PurgeError> {
    let purge = purges.as_slice().first().ok_or("no purge")?;
    purge.batch(now).await
}

async fn log_of(entries: u64) -> Result<MemoryAuditLog, TestError> {
    let log = MemoryAuditLog::new();
    append(&log, 1, entries).await?;
    Ok(log)
}

fn append_later(first: u64, last: u64) -> Change {
    Box::new(move |log| {
        Box::pin(async move {
            let result = append(&log, first, last)
                .await
                .map_err(|error| error.to_string());
            assert_eq!(result, Ok(()), "append during the walk");
        })
    })
}

fn retain_later(expired: u64) -> Change {
    Box::new(move |log| {
        Box::pin(async move {
            let result = retain(&log, expired)
                .await
                .map_err(|error| error.to_string());
            assert_eq!(result, Ok(expired));
        })
    })
}

async fn retain(log: &MemoryAuditLog, expired: u64) -> Result<u64, TestError> {
    let outcome = log
        .apply_retention(&tenant()?, &RetentionPolicy::default(), expiring(expired)?)
        .await?;
    Ok(outcome.deleted)
}

fn unedited(page: Vec<StoredEntry>) -> Vec<StoredEntry> {
    page
}

/// Changes the stored event of entry `SEQ` behind the back of the log.
fn tampered<const SEQ: u64>(mut page: Vec<StoredEntry>) -> Vec<StoredEntry> {
    for entry in page.iter_mut().filter(|entry| entry.seq == SEQ) {
        entry.occurred_at = Timestamp::UNIX_EPOCH;
    }
    page
}

fn tampered_consent(page: Vec<StoredEntry>) -> Vec<StoredEntry> {
    tampered_in(AuditChain::Consent, page)
}

fn tampered_billing(page: Vec<StoredEntry>) -> Vec<StoredEntry> {
    tampered_in(AuditChain::Billing, page)
}

fn tampered_in(chain: AuditChain, page: Vec<StoredEntry>) -> Vec<StoredEntry> {
    if page.iter().any(|entry| entry.chain == chain) {
        tampered::<2>(page)
    } else {
        page
    }
}

fn without<const SEQ: u64>(mut page: Vec<StoredEntry>) -> Vec<StoredEntry> {
    page.retain(|entry| entry.seq != SEQ);
    page
}

#[tokio::test]
async fn an_append_during_the_walk_is_no_break() -> Result<(), TestError> {
    for read in [FIRST_PAGE, SECOND_PAGE] {
        let log = log_of(3).await?;
        let verification = BusyLog::new(&log, unedited)
            .before_read(read, append_later(4, 5))
            .verify()
            .await?;
        assert_eq!(verification, TenantVerification::Intact(5), "read {read}");
    }
    Ok(())
}

#[tokio::test]
async fn retention_during_the_walk_is_no_break() -> Result<(), TestError> {
    for (read, expired, checked) in [
        (FIRST_PAGE, 10, MANY - 10),
        (FIRST_PAGE, MANY, 0),
        (SECOND_PAGE, 600, MANY - 600),
        (SECOND_PAGE, MANY, 0),
        (SECOND_PAGE, 10, MANY),
    ] {
        let log = log_of(MANY).await?;
        let verification = BusyLog::new(&log, unedited)
            .before_read(read, retain_later(expired))
            .verify()
            .await?;
        assert_eq!(
            verification,
            TenantVerification::Intact(checked),
            "{expired} entries expired before read {read}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_tampered_last_entry_is_found_during_an_append() -> Result<(), TestError> {
    let log = log_of(3).await?;
    let verification = BusyLog::new(&log, tampered::<3>)
        .before_read(FIRST_PAGE, append_later(4, 4))
        .verify()
        .await?;
    assert_eq!(
        verification,
        TenantVerification::Broken(AuditChain::Main, ChainBreak::Hash { seq: 3 })
    );
    Ok(())
}

#[tokio::test]
async fn a_missing_last_entry_is_found() -> Result<(), TestError> {
    let missing = ChainBreak::Head {
        head_seq: 3,
        last_seq: 2,
    };
    let log = log_of(3).await?;
    assert_eq!(
        BusyLog::new(&log, without::<3>).verify().await?,
        TenantVerification::Broken(AuditChain::Main, missing.clone())
    );
    assert_eq!(
        BusyLog::new(&log, without::<3>)
            .before_read(FIRST_PAGE, append_later(4, 4))
            .verify()
            .await?,
        TenantVerification::Broken(AuditChain::Main, missing)
    );
    Ok(())
}

#[tokio::test]
async fn a_tampered_entry_appended_during_the_walk_is_found() -> Result<(), TestError> {
    let log = log_of(3).await?;
    let verification = BusyLog::new(&log, tampered::<4>)
        .before_read(FIRST_PAGE, append_later(4, 4))
        .verify()
        .await?;
    assert_eq!(
        verification,
        TenantVerification::Broken(AuditChain::Main, ChainBreak::Hash { seq: 4 })
    );
    Ok(())
}

#[tokio::test]
async fn a_gap_above_the_moved_anchor_is_found() -> Result<(), TestError> {
    let log = log_of(MANY).await?;
    let verification = BusyLog::new(&log, without::<650>)
        .before_read(SECOND_PAGE, retain_later(600))
        .verify()
        .await?;
    assert_eq!(
        verification,
        TenantVerification::Broken(
            AuditChain::Main,
            ChainBreak::Gap {
                seq: 651,
                expected: 650
            }
        )
    );
    Ok(())
}

#[tokio::test]
async fn an_entry_behind_the_head_is_a_break() -> Result<(), TestError> {
    let log = log_of(3).await?;
    let shorter = log
        .head(&tenant()?, AuditChain::Main)
        .await?
        .ok_or("no head")?;
    append(&log, 4, 4).await?;
    assert_eq!(
        BusyLog::new(&log, unedited)
            .with_head(shorter)
            .verify()
            .await?,
        TenantVerification::Broken(
            AuditChain::Main,
            ChainBreak::Head {
                head_seq: 3,
                last_seq: 4
            }
        )
    );
    Ok(())
}

const LATER_THAN_2001: f64 = 1_000_000_000.0;

/// The broken tenants and the verification time set since the last call, which a snapshot resets to zero.
fn drain_gauges(recorder: &DebuggingRecorder) -> [Option<f64>; 2] {
    let samples = recorder.snapshotter().snapshot().into_vec();
    [BROKEN_TENANTS_METRIC, LAST_VERIFIED_METRIC].map(|name| {
        samples
            .iter()
            .find(|(key, ..)| key.key().name() == name)
            .and_then(|(.., value)| match value {
                DebugValue::Gauge(gauge) => Some(gauge.into_inner()),
                DebugValue::Counter(_) | DebugValue::Histogram(_) => None,
            })
    })
}

#[tokio::test]
async fn an_unreadable_chain_fails_the_pass_and_keeps_the_alert() -> Result<(), TestError> {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let log = log_of(3).await?;
    append_to(&log, OTHER_TENANT, 1, 3).await?;
    let unreadable = ChainVerification::new(BusyLog::new(&log, unedited).unreadable(TENANT));

    let pass = unreadable.verify_all().await;
    assert!(matches!(pass, Err(AuditError::Corrupt("unreadable row"))));
    assert_eq!(drain_gauges(&recorder), [None, None], "nobody knows");

    let also_broken = BusyLog::new(&log, tampered::<2>).unreadable(TENANT);
    let pass = ChainVerification::new(also_broken).verify_all().await;
    assert!(pass.is_err());
    assert!(unreadable.verify_all().await.is_err());
    let [broken, verified] = drain_gauges(&recorder);
    assert_eq!(broken, Some(1.0), "the other tenant");
    assert!(verified > Some(LATER_THAN_2001), "{verified:?}");

    assert!(unreadable.verify_all().await.is_err());
    assert_eq!(drain_gauges(&recorder), [Some(0.0); 2], "no gauge was set");

    ChainVerification::new(log).verify_all().await?;
    let [broken, verified] = drain_gauges(&recorder);
    assert_eq!(broken, Some(0.0));
    assert!(verified > Some(LATER_THAN_2001), "{verified:?}");
    Ok(())
}

#[tokio::test]
async fn an_unread_chain_logs_its_cause_once_and_no_value_of_a_row() -> Result<(), TestError> {
    let capture = TraceCapture::install();
    let log = BusyLog::new(&log_of(1).await?, unedited).failing(TENANT, rejected_value);

    let pass = ChainVerification::new(log).verify_all().await;

    assert!(matches!(pass, Err(AuditError::Store(_))));
    assert_failure_logged_once(&capture, VALUE);
    Ok(())
}

const VALUE: &str = "a private note";

fn rejected_value() -> AuditError {
    AuditError::Store(Box::new(baukit_test::rejected_value_error(VALUE)))
}

async fn maintain(log: BusyLog) -> Result<Result<(), JobError>, TestError> {
    let store = MemoryJobStore::new();
    let job = AuditMaintenanceJob::new(log, store.clone(), RetentionPolicy::default())?;
    let now = Timestamp::now();
    job.enqueue_initial(now).await?;
    let claimed = store
        .claim("worker", &[MAINTENANCE_JOB_TYPE], now, LEASE)
        .await?
        .ok_or("no maintenance slot was due")?;
    let cancellation = JobCancellation::detached(JobLease::of(&claimed, "worker"));
    Ok(job.handle(&claimed, cancellation).await)
}

#[tokio::test]
async fn a_failed_maintenance_job_logs_its_cause_once_and_no_value_of_a_row()
-> Result<(), TestError> {
    let log = BusyLog::new(&log_of(1).await?, unedited);
    let unlisted = BusyLog {
        listing: Some(rejected_value),
        ..log.clone()
    };
    let unretained = BusyLog {
        retention: Some(rejected_value),
        ..log.clone()
    };
    for log in [unlisted, unretained, log.failing(TENANT, rejected_value)] {
        let capture = TraceCapture::install();
        let failed = maintain(log).await?;
        assert!(failed.is_err_and(|error| error.to_string() == "audit_chains_unavailable"));
        assert_failure_logged_once(&capture, VALUE);
    }
    Ok(())
}

#[tokio::test]
async fn a_failed_retention_is_logged_beside_an_unread_chain() -> Result<(), TestError> {
    let log = log_of(1).await?;
    append_to(&log, OTHER_TENANT, 1, 1).await?;
    let log = BusyLog {
        retention: Some(rejected_value),
        ..BusyLog::new(&log, unedited).unreadable(TENANT)
    };
    let capture = TraceCapture::install();

    assert!(maintain(log).await?.is_err());

    let causes = |cause: &str| {
        let lines = capture.log_lines();
        lines
            .iter()
            .filter(|line| line.to_string().contains(cause))
            .count()
    };
    assert_eq!(causes("unreadable row"), 1);
    assert_eq!(causes("SQLSTATE 22P02"), 1);
    Ok(())
}

#[tokio::test]
async fn a_first_slot_that_is_not_enqueued_logs_its_cause() -> Result<(), TestError> {
    let pool = sqlx::PgPool::connect_lazy("postgres://localhost/closed")?;
    pool.close().await;
    let store = PostgresJobStore::new(pool);
    let job = AuditMaintenanceJob::new(MemoryAuditLog::new(), store, RetentionPolicy::default())?;
    let capture = TraceCapture::install();

    let failed = job.enqueue_initial(Timestamp::now()).await;

    assert!(failed.is_err_and(|error| error.to_string() == "enqueue_failed"));
    let lines = capture.log_lines();
    let causes = lines
        .iter()
        .filter(|line| line.to_string().contains("closed pool"))
        .count();
    assert_eq!(causes, 1, "{lines:#?}");
    Ok(())
}

#[tokio::test]
async fn the_chain_verifies_after_every_retention_batch() -> Result<(), TestError> {
    const EXPIRED: u64 = 25;
    const LIMIT: NonZeroU32 = NonZeroU32::new(10).unwrap();
    const KEPT_LONGER: u64 = 22;

    let log = log_of(KEPT_LONGER - 1).await?;
    let event = AuditEvent::ConfigChanged {
        actor: Actor::System,
        key: Code::new("feature.flag")?,
    };
    log.append(&tenant()?, &event, written(KEPT_LONGER)?)
        .await?;
    append(&log, KEPT_LONGER + 1, EXPIRED + 5).await?;
    let policy = RetentionPolicy::default().with_days(DataClass::Administration, 1_000)?;
    let now = expiring(EXPIRED)?;
    let verification = ChainVerification::new(log.clone());
    let mut batches = Vec::new();
    let mut next = Some(RetentionCursor::START);
    while let Some(from) = next {
        let batch = log
            .retain_batch(&tenant()?, &policy, now, from, LIMIT)
            .await?;
        assert!(matches!(
            verification.verify_tenant(&tenant()?).await?,
            TenantVerification::Intact(_)
        ));
        if from.chain == AuditChain::Main {
            batches.push((batch.outcome.redacted, batch.outcome.deleted));
        }
        next = batch.next;
    }
    assert_eq!(
        batches,
        [(10, 0), (10, 0), (4, 0), (0, 10), (0, 10), (0, 1)],
        "the config entry holds the anchor and the logins behind it lose their payload"
    );
    Ok(())
}

#[tokio::test]
async fn a_break_in_any_chain_counts_the_tenant_once() -> Result<(), TestError> {
    let log = log_of(2).await?;
    for (seq, purpose) in [(1, "analytics"), (2, "sale")] {
        append_consent(&log, purpose, seq).await?;
        append_purchase(&log, seq).await?;
    }
    assert_eq!(
        ChainVerification::new(log.clone())
            .verify_tenant(&tenant()?)
            .await?,
        TenantVerification::Intact(6)
    );
    for (edit, chain) in [
        (tampered_consent as Edit, AuditChain::Consent),
        (tampered_billing, AuditChain::Billing),
    ] {
        let verification = ChainVerification::new(BusyLog::new(&log, edit));
        assert_eq!(
            verification.verify_tenant(&tenant()?).await?,
            TenantVerification::Broken(chain, ChainBreak::Hash { seq: 2 })
        );
        let summary = verification.verify_all().await?;
        assert_eq!((summary.intact, summary.broken), (0, 1));
    }
    Ok(())
}

#[tokio::test]
async fn an_entry_moved_into_another_chain_is_found() -> Result<(), TestError> {
    let log = MemoryAuditLog::new();
    append_purchase(&log, 1).await?;
    let head = log
        .head(&tenant()?, AuditChain::Billing)
        .await?
        .ok_or("no head")?;
    let entries = log.entries(&tenant()?, AuditChain::Billing, 0, 1).await?;
    let mut moved = entries.first().ok_or("no entry")?.clone();
    let in_consent = |entry: &StoredEntry| -> Result<Option<String>, TestError> {
        let tenant = tenant()?;
        let mut verifier = ChainVerifier::new(&tenant, AuditChain::Consent, &head);
        Ok(verifier.check(entry).err().map(|error| error.to_string()))
    };
    assert_eq!(
        in_consent(&moved)?.as_deref(),
        Some("entry 1: belongs to another chain")
    );
    moved.chain = AuditChain::Consent;
    assert_eq!(
        in_consent(&moved)?.as_deref(),
        Some("entry 1: hash does not match its content")
    );
    Ok(())
}

#[tokio::test]
async fn a_cancelled_purge_leaves_the_next_tenant_alone() -> Result<(), TestError> {
    const ROWS: u64 = 1_500;

    let log = log_of(ROWS).await?;
    append_to(&log, OTHER_TENANT, 1, ROWS).await?;
    let purges = purges(log.clone(), RetentionPolicy::default());
    let now = expiring(ROWS)?;
    while rows(&log, TENANT).await? > 0 {
        let batch = one_batch(&purges, now).await?;
        assert!(batch.deleted <= u64::from(PURGE_BATCH.get()));
        assert!(batch.more, "the other tenant is left");
    }
    assert_eq!(rows(&log, OTHER_TENANT).await?, 1_500);

    let next_run = now.checked_add(SignedDuration::from_hours(24))?;
    let mut deleted = 0;
    loop {
        let batch = one_batch(&purges, next_run).await?;
        deleted += batch.deleted;
        if !batch.more {
            break;
        }
    }
    assert_eq!(deleted, ROWS);
    assert_eq!(rows(&log, OTHER_TENANT).await?, 0);
    Ok(())
}

#[tokio::test]
async fn the_purge_verifies_every_chain_before_it_deletes() -> Result<(), TestError> {
    let log = log_of(3).await?;
    append_to(&log, OTHER_TENANT, 1, 3).await?;
    let purges = purges(
        BusyLog::new(&log, tampered::<2>),
        RetentionPolicy::default(),
    );
    let now = expiring(3)?;
    let mut findings = 0;
    loop {
        let batch = one_batch(&purges, now).await?;
        findings += batch.findings;
        if batch.deleted > 0 {
            assert_eq!(
                findings, 2,
                "both breaks are counted before the first delete"
            );
        }
        if !batch.more {
            break;
        }
    }
    assert_eq!(findings, 2, "counted once");
    Ok(())
}

#[tokio::test]
async fn the_purge_keeps_the_rows_of_an_unreadable_chain_and_fails() -> Result<(), TestError> {
    let log = log_of(3).await?;
    append_to(&log, OTHER_TENANT, 1, 3).await?;
    let purges = purges(
        BusyLog::new(&log, unedited).unreadable(TENANT),
        RetentionPolicy::default(),
    );
    let now = expiring(3)?;
    let error = loop {
        match one_batch(&purges, now).await {
            Ok(batch) => assert!(batch.more, "the purge must not succeed"),
            Err(error) => break error,
        }
    };
    assert!(error.to_string().contains("unreadable row"), "{error}");
    assert_eq!(rows(&log, TENANT).await?, 3);
    assert_eq!(rows(&log, OTHER_TENANT).await?, 0);
    Ok(())
}
