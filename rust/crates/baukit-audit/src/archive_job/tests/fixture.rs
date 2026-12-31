//! What the Docker-gated tests of the archive share.

use std::{
    error::Error,
    ops::Range,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use baukit_core::clock::{Clock, SystemClock};
use baukit_test::PostgresTestContainer;
use bytes::Bytes;
use jiff::{SignedDuration, Timestamp};
use jiff_sqlx::{Timestamp as SqlxTimestamp, ToSqlx as _};
use sqlx::PgPool;
use uuid::Uuid;

use super::{
    ArchiveStores, AuditArchive, AuditArchiveError, ChainSegment, NamedStore, RemovedFromArchive,
    StoreId, chain_run::ChainKey, postgres::ArchiveTables,
};
use crate::{
    Actor, ArchiveDigest, ArchiveError, ArchiveKey, ArchivePart, ArchiveStore, AuditChain,
    AuditError, AuditEvent, AuditLog as _, BillingChange, BillingReference, ChainVerification,
    Code, ConsentChange, EntryHeader, GENESIS, LoginMethod, MemoryArchiveStore, Outcome,
    PostgresAuditLog, RetentionPolicy, StoredEntry, SubjectRef, TenantId, TenantVerification,
    chain_hash, payload_digest, postgres::to_i64,
};

pub(super) type TestResult = Result<(), Box<dyn Error>>;

pub(super) const OLD_DAYS: i64 = 120;

const JOB_MIGRATIONS: [&str; 11] = [
    baukit_jobs::POSTGRES_MIGRATION_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0002_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0003_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0004_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0005_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0006_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0007_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0008_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0009_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0010_SQL,
    baukit_jobs::POSTGRES_MIGRATION_0011_SQL,
];

pub(super) struct Fixture {
    container: PostgresTestContainer,
    pub(super) pool: PgPool,
    pub(super) tables: ArchiveTables,
    pub(super) log: PostgresAuditLog,
    pub(super) now: Timestamp,
}

impl Fixture {
    pub(super) async fn new() -> Result<Self, Box<dyn Error>> {
        let migrations = crate::test_migrations::migrations()?;
        let container = baukit_test::start_postgres_with_migrations(migrations).await?;
        let pool = PgPool::connect(container.connection_url()).await?;
        Ok(Self {
            container,
            log: PostgresAuditLog::new(pool.clone()),
            tables: ArchiveTables::open(pool.clone()).await?,
            pool,
            now: Timestamp::from_second(Timestamp::now().as_second())?,
        })
    }

    /// Adds the tables of `baukit-jobs`.
    pub(super) async fn add_jobs(&self) -> Result<(), sqlx::Error> {
        for migration in JOB_MIGRATIONS {
            sqlx::raw_sql(migration).execute(&self.pool).await?;
        }
        Ok(())
    }

    pub(super) fn url(&self) -> &str {
        self.container.connection_url()
    }

    pub(super) fn days_ago(&self, days: i64) -> Timestamp {
        self.now - SignedDuration::from_hours(24 * days)
    }

    pub(super) async fn append(
        &self,
        tenant: &str,
        event: &AuditEvent,
        days_ago: i64,
    ) -> TestResult {
        let tenant = TenantId::new(tenant)?;
        self.log
            .append(&tenant, event, self.days_ago(days_ago))
            .await?;
        Ok(())
    }

    /// Four entries that are old enough, of two classes, and one that is not.
    pub(super) async fn mixed_chain(
        &self,
        tenant: &str,
    ) -> Result<Vec<StoredEntry>, Box<dyn Error>> {
        for event in [login(1), exported(2), login(2), exported(1)] {
            self.append(tenant, &event, OLD_DAYS).await?;
        }
        self.append(tenant, &login(3), 1).await?;
        self.rows(&main_of(tenant)?).await
    }

    pub(super) async fn rows(&self, key: &ChainKey) -> Result<Vec<StoredEntry>, Box<dyn Error>> {
        Ok(self.log.entries(&key.tenant, key.chain, 0, 10_000).await?)
    }

    pub(super) async fn archive<S: ArchiveStore>(
        &self,
        stores: ArchiveStores<S>,
    ) -> Result<AuditArchive<S>, AuditArchiveError> {
        AuditArchive::open(self.pool.clone(), stores, &RetentionPolicy::default()).await
    }

    /// The entries that the stored segments hold, each checked, in order.
    pub(super) async fn archived(
        &self,
        key: &ChainKey,
        store: &impl ArchiveStore,
    ) -> Result<Vec<StoredEntry>, Box<dyn Error>> {
        let segments: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM baukit_audit_archive_segments \
             WHERE tenant_id = $1 AND status = 'stored' ORDER BY first_seq",
        )
        .bind(key.text())
        .fetch_all(&self.pool)
        .await?;
        let mut entries = Vec::new();
        for segment in segments {
            let objects: Vec<(String, i64, Vec<u8>)> = sqlx::query_as(
                "SELECT part, length, sha256 FROM baukit_audit_archive_objects \
                 WHERE segment = $1 ORDER BY part <> 'headers', part",
            )
            .bind(segment)
            .fetch_all(&self.pool)
            .await?;
            let mut bodies = Vec::new();
            for (part, length, sha256) in objects {
                let name = format!("{}/{segment}/{part}", key.chain.as_str());
                let digest = ArchiveDigest {
                    length: u64::try_from(length)?,
                    sha256: sha256.as_slice().try_into()?,
                };
                bodies.push(
                    store
                        .read_verified(&ArchiveKey::new(&name)?, &digest)
                        .await?,
                );
            }
            let (headers, payloads) = bodies.split_first().ok_or("a segment without objects")?;
            let segment = ChainSegment::decode(headers, payloads.iter().map(AsRef::as_ref))?;
            entries.extend_from_slice(segment.entries());
        }
        Ok(entries)
    }

    /// Checks that the archive and the entry rows together hold `all`, each entry once.
    pub(super) async fn assert_all_kept(
        &self,
        key: &ChainKey,
        store: &impl ArchiveStore,
        all: &[StoredEntry],
    ) -> Result<usize, Box<dyn Error>> {
        let mut kept = self.archived(key, store).await?;
        let archived = kept.len();
        kept.extend(self.rows(key).await?);
        assert_eq!(kept, all);
        let verified = ChainVerification::new(self.log.clone())
            .verify_tenant(&key.tenant)
            .await?;
        assert!(matches!(verified, TenantVerification::Intact(_)));
        Ok(archived)
    }

    pub(super) async fn statuses(&self) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar("SELECT status FROM baukit_audit_archive_segments ORDER BY status")
            .fetch_all(&self.pool)
            .await
    }

    /// Moves the deadline of every run into the past, as if its time had passed.
    pub(super) async fn pass_deadlines(&self) -> TestResult {
        self.unguarded(
            "baukit_audit_archive_segments",
            "UPDATE baukit_audit_archive_segments SET deadline = now() - interval '1 second'",
        )
        .await
    }

    /// Moves the deadline of every run so far back that none of its objects can still arrive.
    pub(super) async fn pass_grace(&self) -> TestResult {
        self.unguarded(
            "baukit_audit_archive_segments",
            "UPDATE baukit_audit_archive_segments SET deadline = now() - interval '25 hours'",
        )
        .await
    }

    /// Runs one cleanup with `policy`.
    pub(super) async fn clean<S: ArchiveStore>(
        &self,
        stores: ArchiveStores<S>,
        policy: &RetentionPolicy,
    ) -> Result<RemovedFromArchive, AuditArchiveError> {
        AuditArchive::open(self.pool.clone(), stores, policy)
            .await?
            .remove_expired()
            .await
    }

    pub(super) async fn unguarded(&self, table: &str, sql: &str) -> TestResult {
        let sql = format!(
            "ALTER TABLE {table} DISABLE TRIGGER USER; {sql}; ALTER TABLE {table} ENABLE TRIGGER USER;"
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub(super) async fn consent_end(
        &self,
        key: &ChainKey,
    ) -> Result<Option<Timestamp>, Box<dyn Error>> {
        let ended: Option<SqlxTimestamp> = sqlx::query_scalar(
            "SELECT ended_at FROM baukit_audit_archived_consents \
             WHERE tenant_id = $1 AND change = 'granted' ORDER BY seq LIMIT 1",
        )
        .bind(key.text())
        .fetch_one(&self.pool)
        .await?;
        Ok(ended.map(SqlxTimestamp::to_jiff))
    }

    pub(super) async fn insert(&self, key: &ChainKey, entries: &[StoredEntry]) -> TestResult {
        sqlx::query(
            "INSERT INTO baukit_audit_heads (tenant_id, seq, hash, anchor_seq, anchor_prev_hash) \
             VALUES ($1, 0, $2, 1, $2) ON CONFLICT DO NOTHING",
        )
        .bind(key.text())
        .bind(GENESIS.as_slice())
        .execute(&self.pool)
        .await?;
        for part in entries.chunks(5_000) {
            let column = |hash: fn(&StoredEntry) -> crate::Hash| -> Vec<Vec<u8>> {
                part.iter().map(|entry| hash(entry).to_vec()).collect()
            };
            sqlx::query(
                "INSERT INTO baukit_audit_entries (tenant_id, seq, occurred_at, data_class, event_type, \
                 event_version, subject, payload, payload_digest, prev_hash, hash) \
                 SELECT $1, * FROM unnest($2::bigint[], $3::timestamptz[], $4::text[], $5::text[], \
                   $6::bigint[], $7::uuid[], $8::jsonb[], $9::bytea[], $10::bytea[], $11::bytea[])",
            )
            .bind(key.text())
            .bind(part.iter().map(|entry| to_i64(entry.seq)).collect::<Result<Vec<_>, _>>()?)
            .bind(part.iter().map(|entry| entry.occurred_at.to_sqlx()).collect::<Vec<_>>())
            .bind(part.iter().map(|entry| entry.data_class.as_str()).collect::<Vec<_>>())
            .bind(part.iter().map(|entry| entry.event_type.as_str()).collect::<Vec<_>>())
            .bind(part.iter().map(|entry| i64::from(entry.event_version)).collect::<Vec<_>>())
            .bind(part.iter().map(|entry| entry.subject.map(|it| it.as_uuid())).collect::<Vec<_>>())
            .bind(part.iter().map(|entry| entry.payload.clone()).collect::<Vec<_>>())
            .bind(column(|entry| entry.payload_digest))
            .bind(column(|entry| entry.prev_hash))
            .bind(column(|entry| entry.hash))
            .execute(&self.pool)
            .await?;
        }
        let last = entries.last().ok_or("no entries")?;
        sqlx::query("UPDATE baukit_audit_heads SET seq = $2, hash = $3 WHERE tenant_id = $1")
            .bind(key.text())
            .bind(to_i64(last.seq)?)
            .bind(last.hash.as_slice())
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

/// The keys of all objects without the ones that claim the store.
pub(super) fn objects(store: &MemoryArchiveStore) -> Vec<ArchiveKey> {
    let mut keys = store.keys();
    keys.retain(|key| !is_claim(key));
    keys
}

pub(super) fn is_claim(key: &ArchiveKey) -> bool {
    key.as_str().starts_with("owner/")
}

/// A store that deletes no object whose name contains one of the texts, and answers for no object that contains
/// one of the others.
#[derive(Clone, Debug, Default)]
pub(super) struct RefusingStore {
    pub(super) inner: MemoryArchiveStore,
    refused: Arc<Mutex<Vec<String>>>,
    silent: Arc<Mutex<Vec<String>>>,
    unanswered: Arc<AtomicU32>,
}

#[derive(Debug, thiserror::Error)]
#[error("the object is locked")]
struct Locked;

impl RefusingStore {
    pub(super) fn refuse(&self, names: impl IntoIterator<Item = String>) {
        *self.refused.lock().expect("no test panicked") = names.into_iter().collect();
    }

    /// Lets reads and writes of these objects fail.
    pub(super) fn silence(&self, names: impl IntoIterator<Item = String>) {
        *self.silent.lock().expect("no test panicked") = names.into_iter().collect();
    }

    /// How many calls failed because of [`Self::silence`].
    pub(super) fn unanswered(&self) -> u32 {
        self.unanswered.load(Ordering::SeqCst)
    }

    fn answer(&self, key: &ArchiveKey) -> Result<(), ArchiveError> {
        let silent = self.silent.lock().expect("no test panicked");
        if silent.iter().any(|name| key.as_str().contains(name)) {
            self.unanswered.fetch_add(1, Ordering::SeqCst);
            return Err(ArchiveError::Unavailable(Box::new(Locked)));
        }
        Ok(())
    }
}

impl ArchiveStore for RefusingStore {
    async fn put(&self, key: &ArchiveKey, body: Bytes) -> Result<(), ArchiveError> {
        self.answer(key)?;
        self.inner.put(key, body).await
    }

    async fn read_range(
        &self,
        key: &ArchiveKey,
        range: Range<u64>,
    ) -> Result<ArchivePart, ArchiveError> {
        self.answer(key)?;
        self.inner.read_range(key, range).await
    }

    async fn delete(&self, key: &ArchiveKey) -> Result<(), ArchiveError> {
        let refused = {
            let names = self.refused.lock().expect("no test panicked");
            names.iter().any(|name| key.as_str().contains(name))
        };
        if refused {
            return Err(ArchiveError::Unavailable(Box::new(Locked)));
        }
        self.inner.delete(key).await
    }
}

/// A clock on which every look at the time costs `step`.
#[derive(Clone, Debug)]
pub(super) struct SlowClock {
    step: Duration,
    looks: Arc<AtomicU32>,
    start: Instant,
}

impl SlowClock {
    pub(super) fn new(step: Duration) -> Self {
        Self {
            step,
            looks: Arc::default(),
            start: Instant::now(),
        }
    }
}

impl Clock for SlowClock {
    fn now(&self) -> Timestamp {
        SystemClock.now()
    }

    fn instant(&self) -> Instant {
        self.start + self.step * self.looks.fetch_add(1, Ordering::SeqCst)
    }
}

/// A store that replaces an object when its name is taken.
#[derive(Clone, Debug, Default)]
pub(super) struct ReplacingStore {
    pub(super) inner: MemoryArchiveStore,
}

impl ArchiveStore for ReplacingStore {
    async fn put(&self, key: &ArchiveKey, body: Bytes) -> Result<(), ArchiveError> {
        self.inner.overwrite(key, body);
        Ok(())
    }

    async fn read_range(
        &self,
        key: &ArchiveKey,
        range: Range<u64>,
    ) -> Result<ArchivePart, ArchiveError> {
        self.inner.read_range(key, range).await
    }

    async fn delete(&self, key: &ArchiveKey) -> Result<(), ArchiveError> {
        self.inner.delete(key).await
    }
}

/// A store whose `put` does not do what it answers, either for the claims or for all other objects.
#[derive(Clone, Debug, Default)]
pub(super) struct LyingStore {
    pub(super) about_claims: bool,
    pub(super) inner: MemoryArchiveStore,
    pub(super) truncates: bool,
    pub(super) loses_answers: bool,
    pub(super) used: Arc<AtomicBool>,
}

#[derive(Debug, thiserror::Error)]
#[error("the answer got lost")]
pub(super) struct LostAnswer;

impl ArchiveStore for LyingStore {
    async fn put(&self, key: &ArchiveKey, body: Bytes) -> Result<(), ArchiveError> {
        if is_claim(key) != self.about_claims {
            return self.inner.put(key, body).await;
        }
        self.used.store(true, Ordering::SeqCst);
        let kept = if self.truncates {
            body.slice(..body.len() / 2)
        } else {
            body
        };
        self.inner.put(key, kept).await?;
        if self.loses_answers {
            return Err(ArchiveError::Unavailable(Box::new(LostAnswer)));
        }
        Ok(())
    }

    async fn read_range(
        &self,
        key: &ArchiveKey,
        range: Range<u64>,
    ) -> Result<ArchivePart, ArchiveError> {
        self.inner.read_range(key, range).await
    }

    async fn delete(&self, key: &ArchiveKey) -> Result<(), ArchiveError> {
        self.inner.delete(key).await
    }
}

pub(super) fn named<S>(id: &str, store: S) -> NamedStore<S> {
    NamedStore {
        id: StoreId::new(id).expect("a store id"),
        store,
    }
}

pub(super) fn one<S: Clone>(store: &S) -> ArchiveStores<S> {
    ArchiveStores::One(named("first", store.clone()))
}

pub(super) fn two<S: Clone>(first: &S, second: &S) -> ArchiveStores<S> {
    ArchiveStores::Two {
        first: named("first", first.clone()),
        second: named("second", second.clone()),
    }
}

pub(super) fn subject(person: u128) -> SubjectRef {
    SubjectRef::from_uuid(Uuid::from_u128(person))
}

pub(super) fn login(person: u128) -> AuditEvent {
    AuditEvent::Login {
        subject: subject(person),
        method: LoginMethod::Oidc,
        outcome: Outcome::Succeeded,
    }
}

pub(super) fn exported(person: u128) -> AuditEvent {
    AuditEvent::DataExported {
        actor: Actor::System,
        subject: subject(person),
        request_id: Uuid::from_u128(person),
    }
}

pub(super) fn erased(person: u128) -> AuditEvent {
    AuditEvent::SubjectErased {
        actor: Actor::System,
        subject: subject(person),
        request_id: Uuid::from_u128(person),
    }
}

pub(super) fn consent(change: ConsentChange, person: u128) -> Result<AuditEvent, Box<dyn Error>> {
    Ok(AuditEvent::ConsentChanged {
        subject: subject(person),
        purpose: Code::new("analytics")?,
        policy_version: Code::new("v1")?,
        change,
        given_at: None,
    })
}

pub(super) fn purchase() -> Result<AuditEvent, Box<dyn Error>> {
    Ok(AuditEvent::BillingChanged {
        subject: subject(1),
        change: BillingChange::Purchased,
        reference: BillingReference::new("INV/2026#1")?,
    })
}

pub(super) fn key(tenant: &str, chain: AuditChain) -> Result<ChainKey, AuditError> {
    Ok(ChainKey {
        tenant: TenantId::new(tenant)?,
        chain,
    })
}

pub(super) fn main_of(tenant: &str) -> Result<ChainKey, AuditError> {
    key(tenant, AuditChain::Main)
}

/// A chain with these events, each written with its version at its time.
pub(super) fn chain_of(
    key: &ChainKey,
    events: impl IntoIterator<Item = (AuditEvent, u32, Timestamp)>,
) -> Result<Vec<StoredEntry>, AuditError> {
    let mut prev_hash = GENESIS;
    let mut entries = Vec::new();
    for (seq, (event, event_version, occurred_at)) in (1..).zip(events) {
        let header = EntryHeader {
            tenant: &key.tenant,
            chain: key.chain,
            seq,
            occurred_at,
            data_class: event.data_class_at(event_version),
            event_type: event.event_type(),
            event_version,
            subject: event.subject(),
            payload_digest: payload_digest(&event)?,
        };
        let hash = chain_hash(&prev_hash, &header)?;
        entries.push(StoredEntry {
            tenant: key.tenant.clone(),
            chain: key.chain,
            seq,
            occurred_at,
            data_class: header.data_class,
            event_type: header.event_type.to_owned(),
            event_version,
            subject: header.subject,
            payload: serde_json::to_value(&event).ok(),
            payload_digest: header.payload_digest,
            prev_hash,
            hash,
        });
        prev_hash = hash;
    }
    Ok(entries)
}
