//! Verification while other writers append to the log or apply retention to it.
use std::{
    error::Error,
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use baukit_audit::{
    AuditError, AuditEvent, AuditLog, BROKEN_TENANTS_METRIC, ChainBreak, ChainHead,
    ChainVerification, LoginMethod, MemoryAuditLog, Outcome, RetentionOutcome, RetentionPolicy,
    StoredEntry, SubjectRef, TenantId, TenantVerification,
};
use baukit_telemetry::metrics;
use jiff::{SignedDuration, Timestamp};
use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use uuid::Uuid;

const START_SECOND: i64 = 1_800_000_000;
/// More than one page of the walk.
const MANY: u64 = 700;

type TestError = Box<dyn Error + Send + Sync>;
type Change = Box<dyn FnOnce(MemoryAuditLog) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send>;
type Edit = fn(Vec<StoredEntry>) -> Vec<StoredEntry>;

/// A log that another writer changes right before one of the reads of the walk, and that returns
/// edited entries.
#[derive(Clone)]
struct BusyLog {
    log: MemoryAuditLog,
    reads: Arc<AtomicUsize>,
    change: Arc<Mutex<Option<(usize, Change)>>>,
    edit: Edit,
    head: Option<ChainHead>,
    unreadable: Option<&'static str>,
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
        }
    }

    fn with_head(mut self, head: ChainHead) -> Self {
        self.head = Some(head);
        self
    }

    fn unreadable(mut self, tenant: &'static str) -> Self {
        self.unreadable = Some(tenant);
        self
    }

    fn before_read(self, read: usize, change: Change) -> Self {
        if let Ok(mut slot) = self.change.lock() {
            *slot = Some((read, change));
        }
        self
    }

    async fn read(&self) {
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
        after_seq: u64,
        limit: u32,
    ) -> Result<Vec<StoredEntry>, AuditError> {
        self.read().await;
        if self.unreadable == Some(tenant.as_str()) {
            return Err(AuditError::Corrupt("unreadable row"));
        }
        let page = self.log.entries(tenant, after_seq, limit).await?;
        Ok((self.edit)(page))
    }

    async fn head(&self, tenant: &TenantId) -> Result<Option<ChainHead>, AuditError> {
        self.read().await;
        match &self.head {
            Some(head) => Ok(Some(head.clone())),
            None => self.log.head(tenant).await,
        }
    }

    async fn tenants(
        &self,
        after: Option<&TenantId>,
        limit: u32,
    ) -> Result<Vec<TenantId>, AuditError> {
        self.log.tenants(after, limit).await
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

    async fn apply_retention(
        &self,
        tenant: &TenantId,
        policy: &RetentionPolicy,
        now: Timestamp,
    ) -> Result<RetentionOutcome, AuditError> {
        self.log.apply_retention(tenant, policy, now).await
    }
}

const FIRST_PAGE: usize = 1;
const SECOND_PAGE: usize = 2;

const TENANT: &str = "tenant-a";
const OTHER_TENANT: &str = "tenant-b";

fn tenant() -> Result<TenantId, AuditError> {
    TenantId::new(TENANT)
}

/// Entry `seq` is written `seq` hours after the start.
fn written(seq: u64) -> Result<Timestamp, jiff::Error> {
    Timestamp::from_second(START_SECOND)?
        .checked_add(SignedDuration::from_hours(i64::try_from(seq).unwrap_or(0)))
}

/// A time at which `expired` entries are past their retention.
fn expiring(expired: u64) -> Result<Timestamp, TestError> {
    let first_kept = written(expired + 1)?;
    let period = RetentionPolicy::default().period(baukit_audit::DataClass::Security);
    Ok(first_kept.checked_add(period)?)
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
        TenantVerification::Broken(ChainBreak::Hash { seq: 3 })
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
        TenantVerification::Broken(missing.clone())
    );
    assert_eq!(
        BusyLog::new(&log, without::<3>)
            .before_read(FIRST_PAGE, append_later(4, 4))
            .verify()
            .await?,
        TenantVerification::Broken(missing)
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
        TenantVerification::Broken(ChainBreak::Hash { seq: 4 })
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
        TenantVerification::Broken(ChainBreak::Gap {
            seq: 651,
            expected: 650
        })
    );
    Ok(())
}

#[tokio::test]
async fn an_entry_behind_the_head_is_a_break() -> Result<(), TestError> {
    let log = log_of(3).await?;
    let shorter = log.head(&tenant()?).await?.ok_or("no head")?;
    append(&log, 4, 4).await?;
    assert_eq!(
        BusyLog::new(&log, unedited)
            .with_head(shorter)
            .verify()
            .await?,
        TenantVerification::Broken(ChainBreak::Head {
            head_seq: 3,
            last_seq: 4
        })
    );
    Ok(())
}

fn broken_tenants(recorder: &DebuggingRecorder) -> Option<f64> {
    recorder
        .snapshotter()
        .snapshot()
        .into_vec()
        .into_iter()
        .find(|(key, ..)| key.key().name() == BROKEN_TENANTS_METRIC)
        .and_then(|(.., value)| match value {
            DebugValue::Gauge(gauge) => Some(gauge.into_inner()),
            DebugValue::Counter(_) | DebugValue::Histogram(_) => None,
        })
}

#[tokio::test]
async fn an_unreadable_chain_fails_the_pass_and_keeps_the_alert() -> Result<(), TestError> {
    let recorder = DebuggingRecorder::new();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let log = log_of(3).await?;
    append_to(&log, OTHER_TENANT, 1, 3).await?;

    let unreadable = BusyLog::new(&log, unedited).unreadable(TENANT);
    let pass = ChainVerification::new(unreadable).verify_all().await;
    assert!(matches!(pass, Err(AuditError::Corrupt("unreadable row"))));
    assert_eq!(broken_tenants(&recorder), None, "nobody knows");

    let also_broken = BusyLog::new(&log, tampered::<2>).unreadable(TENANT);
    let pass = ChainVerification::new(also_broken).verify_all().await;
    assert!(pass.is_err());
    assert_eq!(broken_tenants(&recorder), Some(1.0), "the other tenant");

    ChainVerification::new(log).verify_all().await?;
    assert_eq!(broken_tenants(&recorder), Some(0.0));
    Ok(())
}
