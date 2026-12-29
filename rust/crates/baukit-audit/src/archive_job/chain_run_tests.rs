//! Docker-gated tests of the archive run for chains. Each one is named after what a run must not do.

use std::{
    error::Error,
    ops::Range,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use baukit_core::clock::SystemClock;
use baukit_test::PostgresTestContainer;
use bytes::Bytes;
use jiff::{SignedDuration, Timestamp};
use jiff_sqlx::{Timestamp as SqlxTimestamp, ToSqlx as _};
use sqlx::PgPool;

use super::*;
use crate::{
    Actor, ArchiveDigest, ArchiveError, ArchiveKey, ArchivePart, AuditError, AuditEvent,
    AuditLog as _, BillingChange, BillingReference, ChainVerification, Code, ConsentChange,
    DataClass, EntryHeader, GENESIS, LoginMethod, MemoryArchiveStore, Outcome, PostgresAuditLog,
    RetentionPolicy, StoredEntry, SubjectRef, TenantVerification,
    archive_job::{limits::BATCH_ROWS, service::AuditArchive},
    chain_hash, payload_digest,
    postgres::to_i64,
};

type TestResult = Result<(), Box<dyn Error>>;

const OLD_DAYS: i64 = 120;

struct Fixture {
    _container: PostgresTestContainer,
    pool: PgPool,
    tables: ArchiveTables,
    log: PostgresAuditLog,
    now: Timestamp,
}

impl Fixture {
    async fn new() -> Result<Self, Box<dyn Error>> {
        let migrations = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations");
        let container = baukit_test::start_postgres_with_migrations(migrations).await?;
        let pool = PgPool::connect(container.connection_url()).await?;
        Ok(Self {
            _container: container,
            log: PostgresAuditLog::new(pool.clone()),
            tables: ArchiveTables::open(pool.clone()).await?,
            pool,
            now: Timestamp::from_second(Timestamp::now().as_second())?,
        })
    }

    fn days_ago(&self, days: i64) -> Timestamp {
        self.now - SignedDuration::from_hours(24 * days)
    }

    async fn append(&self, tenant: &str, event: &AuditEvent, days_ago: i64) -> TestResult {
        let tenant = TenantId::new(tenant)?;
        self.log
            .append(&tenant, event, self.days_ago(days_ago))
            .await?;
        Ok(())
    }

    /// Four entries that are old enough, of two classes, and one that is not.
    async fn mixed_chain(&self, tenant: &str) -> Result<Vec<StoredEntry>, Box<dyn Error>> {
        for event in [login(1), exported(2), login(2), exported(1)] {
            self.append(tenant, &event, OLD_DAYS).await?;
        }
        self.append(tenant, &login(3), 1).await?;
        self.rows(&main_of(tenant)?).await
    }

    async fn rows(&self, key: &ChainKey) -> Result<Vec<StoredEntry>, Box<dyn Error>> {
        Ok(self.log.entries(&key.tenant, key.chain, 0, 10_000).await?)
    }

    async fn archive<S: ArchiveStore>(
        &self,
        stores: ArchiveStores<S>,
    ) -> Result<AuditArchive<S>, AuditArchiveError> {
        AuditArchive::open(self.pool.clone(), stores, &RetentionPolicy::default()).await
    }

    /// The entries that the stored segments hold, each checked, in order.
    async fn archived(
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
    async fn assert_all_kept(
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

    async fn statuses(&self) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar("SELECT status FROM baukit_audit_archive_segments ORDER BY status")
            .fetch_all(&self.pool)
            .await
    }

    /// Moves the deadline of every run into the past, as if its time had passed.
    async fn pass_deadlines(&self) -> TestResult {
        self.unguarded(
            "baukit_audit_archive_segments",
            "UPDATE baukit_audit_archive_segments SET deadline = now() - interval '1 second'",
        )
        .await
    }

    async fn unguarded(&self, table: &str, sql: &str) -> TestResult {
        let sql = format!(
            "ALTER TABLE {table} DISABLE TRIGGER USER; {sql}; ALTER TABLE {table} ENABLE TRIGGER USER;"
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn consent_end(&self, key: &ChainKey) -> Result<Option<Timestamp>, Box<dyn Error>> {
        let ended: Option<SqlxTimestamp> = sqlx::query_scalar(
            "SELECT ended_at FROM baukit_audit_archived_consents \
             WHERE tenant_id = $1 AND change = 'granted' ORDER BY seq LIMIT 1",
        )
        .bind(key.text())
        .fetch_one(&self.pool)
        .await?;
        Ok(ended.map(SqlxTimestamp::to_jiff))
    }

    async fn insert(&self, key: &ChainKey, entries: &[StoredEntry]) -> TestResult {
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

/// A store whose next `put` does not do what it answers.
#[derive(Clone, Debug, Default)]
struct LyingStore {
    inner: MemoryArchiveStore,
    truncates: bool,
    loses_answers: bool,
    used: Arc<AtomicBool>,
}

#[derive(Debug, thiserror::Error)]
#[error("the answer got lost")]
struct LostAnswer;

impl ArchiveStore for LyingStore {
    async fn put(&self, key: &ArchiveKey, body: Bytes) -> Result<(), ArchiveError> {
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

fn subject(person: u128) -> SubjectRef {
    SubjectRef::from_uuid(Uuid::from_u128(person))
}

fn login(person: u128) -> AuditEvent {
    AuditEvent::Login {
        subject: subject(person),
        method: LoginMethod::Oidc,
        outcome: Outcome::Succeeded,
    }
}

fn exported(person: u128) -> AuditEvent {
    AuditEvent::DataExported {
        actor: Actor::System,
        subject: subject(person),
        request_id: Uuid::from_u128(person),
    }
}

fn erased(person: u128) -> AuditEvent {
    AuditEvent::SubjectErased {
        actor: Actor::System,
        subject: subject(person),
        request_id: Uuid::from_u128(person),
    }
}

fn consent(change: ConsentChange, person: u128) -> Result<AuditEvent, Box<dyn Error>> {
    Ok(AuditEvent::ConsentChanged {
        subject: subject(person),
        purpose: Code::new("analytics")?,
        policy_version: Code::new("v1")?,
        change,
        given_at: None,
    })
}

fn purchase() -> Result<AuditEvent, Box<dyn Error>> {
    Ok(AuditEvent::BillingChanged {
        subject: subject(1),
        change: BillingChange::Purchased,
        reference: BillingReference::new("INV/2026#1")?,
    })
}

fn key(tenant: &str, chain: AuditChain) -> Result<ChainKey, AuditError> {
    Ok(ChainKey {
        tenant: TenantId::new(tenant)?,
        chain,
    })
}

fn main_of(tenant: &str) -> Result<ChainKey, AuditError> {
    key(tenant, AuditChain::Main)
}

/// A chain with these events, each written with its version at its time.
fn chain_of(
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

#[derive(Clone, Copy, Debug)]
enum Crash {
    AfterBegin,
    AfterRead,
    BetweenObjects,
    AfterWrite,
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_run_that_stops_after_any_step_loses_and_doubles_nothing() -> TestResult {
    let fixture = Fixture::new().await?;
    for (number, crash) in [
        Crash::AfterBegin,
        Crash::AfterRead,
        Crash::BetweenObjects,
        Crash::AfterWrite,
    ]
    .into_iter()
    .enumerate()
    {
        let tenant = format!("tenant-{number}");
        let all = fixture.mixed_chain(&tenant).await?;
        let key = main_of(&tenant)?;
        let store = MemoryArchiveStore::new();
        let stores = ArchiveStores::One(store.clone());

        let run = ChainRun::begin(&fixture.tables, &stores, &SystemClock, &key)
            .await?
            .ok_or("busy")?;
        assert_eq!(store.keys(), []);
        if !matches!(crash, Crash::AfterBegin) {
            let segment = run.read(BATCH_ROWS).await?.ok_or("nothing to archive")?;
            let objects = segment.encode()?;
            let written = match crash {
                Crash::AfterBegin | Crash::AfterRead => 0,
                Crash::BetweenObjects => 1,
                Crash::AfterWrite => objects.len(),
            };
            run.write(&objects[..written]).await?;
        }
        assert_eq!(
            fixture.assert_all_kept(&key, &store, &all).await?,
            0,
            "{crash:?}"
        );

        let next = archive_batch(&fixture.tables, &stores, &SystemClock, &key, BATCH_ROWS).await?;
        assert_eq!(next, ChainOutcome::Busy, "{crash:?}");

        fixture.pass_deadlines().await?;
        let next = archive_batch(&fixture.tables, &stores, &SystemClock, &key, BATCH_ROWS).await?;
        assert!(
            matches!(next, ChainOutcome::Stored(4)),
            "{crash:?}: {next:?}"
        );
        assert_eq!(
            fixture.assert_all_kept(&key, &store, &all).await?,
            4,
            "{crash:?}"
        );

        let next = archive_batch(&fixture.tables, &stores, &SystemClock, &key, BATCH_ROWS).await?;
        assert_eq!(next, ChainOutcome::Nothing, "{crash:?}");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_run_does_not_delete_before_it_reads_every_object_back() -> TestResult {
    let fixture = Fixture::new().await?;
    let all = fixture.mixed_chain("tenant-a").await?;
    let key = main_of("tenant-a")?;
    let store = LyingStore {
        truncates: true,
        ..LyingStore::default()
    };
    let stores = ArchiveStores::One(store.clone());

    let failed = archive_batch(&fixture.tables, &stores, &SystemClock, &key, BATCH_ROWS).await;
    assert!(
        matches!(failed, Err(AuditArchiveError::Archive(_))),
        "{failed:?}"
    );
    assert_eq!(fixture.rows(&key).await?, all);
    assert_eq!(fixture.statuses().await?, ["abandoned"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_name_that_is_taken_does_not_count_as_stored() -> TestResult {
    let fixture = Fixture::new().await?;
    let all = fixture.mixed_chain("tenant-a").await?;
    let key = main_of("tenant-a")?;
    let store = MemoryArchiveStore::new();
    let stores = ArchiveStores::One(store.clone());

    let run = ChainRun::begin(&fixture.tables, &stores, &SystemClock, &key)
        .await?
        .ok_or("busy")?;
    let segment = run.read(BATCH_ROWS).await?.ok_or("nothing to archive")?;
    let objects = segment.encode()?;
    store.overwrite(&objects[1].key, Bytes::from_static(b"other bytes"));
    let written = run.write(&objects).await;
    assert!(
        matches!(written, Err(AuditArchiveError::Archive(_))),
        "{written:?}"
    );
    assert_eq!(fixture.rows(&key).await?, all);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_store_that_loses_answers_still_gets_the_entries() -> TestResult {
    let fixture = Fixture::new().await?;
    let all = fixture.mixed_chain("tenant-a").await?;
    let key = main_of("tenant-a")?;
    let store = LyingStore {
        loses_answers: true,
        ..LyingStore::default()
    };
    let stores = ArchiveStores::One(store.clone());

    let done = archive_batch(&fixture.tables, &stores, &SystemClock, &key, BATCH_ROWS).await?;
    assert!(matches!(done, ChainOutcome::Stored(4)), "{done:?}");
    assert!(store.used.load(Ordering::SeqCst));
    assert_eq!(fixture.assert_all_kept(&key, &store, &all).await?, 4);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_object_that_lands_late_does_not_disturb_the_next_run() -> TestResult {
    let fixture = Fixture::new().await?;
    let all = fixture.mixed_chain("tenant-a").await?;
    let key = main_of("tenant-a")?;
    let store = MemoryArchiveStore::new();
    let stores = ArchiveStores::One(store.clone());

    store.delay_next_put();
    let failed = archive_batch(&fixture.tables, &stores, &SystemClock, &key, BATCH_ROWS).await;
    assert!(failed.is_err());
    assert_eq!(fixture.rows(&key).await?, all);

    let done = archive_batch(&fixture.tables, &stores, &SystemClock, &key, BATCH_ROWS).await?;
    assert!(matches!(done, ChainOutcome::Stored(4)), "{done:?}");
    store.land_delayed_puts();
    assert_eq!(fixture.assert_all_kept(&key, &store, &all).await?, 4);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_run_that_lost_its_row_deletes_nothing() -> TestResult {
    let fixture = Fixture::new().await?;
    let all = fixture.mixed_chain("tenant-a").await?;
    let key = main_of("tenant-a")?;
    let store = MemoryArchiveStore::new();
    let stores = ArchiveStores::One(store.clone());

    let slow = ChainRun::begin(&fixture.tables, &stores, &SystemClock, &key)
        .await?
        .ok_or("busy")?;
    let segment = slow.read(BATCH_ROWS).await?.ok_or("nothing to archive")?;
    let objects = segment.encode()?;
    slow.write(&objects).await?;
    fixture.pass_deadlines().await?;
    let overdue = slow.commit(&segment, &objects).await;
    assert!(
        matches!(overdue, Err(AuditArchiveError::Overdue)),
        "{overdue:?}"
    );
    assert_eq!(fixture.rows(&key).await?, all);

    archive_batch(&fixture.tables, &stores, &SystemClock, &key, BATCH_ROWS).await?;
    let late = slow.commit(&segment, &objects).await;
    assert!(matches!(late, Err(AuditArchiveError::Overdue)), "{late:?}");
    assert_eq!(fixture.assert_all_kept(&key, &store, &all).await?, 4);
    assert_eq!(fixture.statuses().await?, ["abandoned", "stored"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_run_deletes_only_the_rows_that_its_segment_holds() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.mixed_chain("tenant-a").await?;
    let key = main_of("tenant-a")?;
    let store = MemoryArchiveStore::new();
    let stores = ArchiveStores::One(store.clone());

    let run = ChainRun::begin(&fixture.tables, &stores, &SystemClock, &key)
        .await?
        .ok_or("busy")?;
    let segment = run.read(BATCH_ROWS).await?.ok_or("nothing to archive")?;
    let objects = segment.encode()?;
    run.write(&objects).await?;
    fixture.append("tenant-a", &login(4), OLD_DAYS).await?;
    sqlx::query("UPDATE baukit_audit_entries SET payload = NULL WHERE seq = 2")
        .execute(&fixture.pool)
        .await?;
    let redacted = fixture.rows(&key).await?;

    assert_eq!(run.commit(&segment, &objects).await?, ChainOutcome::Changed);
    assert_eq!(fixture.rows(&key).await?, redacted);
    run.give_up().await?;

    let done = archive_batch(&fixture.tables, &stores, &SystemClock, &key, BATCH_ROWS).await?;
    assert!(matches!(done, ChainOutcome::Stored(4)), "{done:?}");
    assert_eq!(fixture.assert_all_kept(&key, &store, &redacted).await?, 4);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_long_chain_leaves_in_segments_of_a_week() -> TestResult {
    let fixture = Fixture::new().await?;
    for days_ago in [130, 125, 122, 110, 95, 94] {
        fixture.append("tenant-a", &login(1), days_ago).await?;
    }
    let key = main_of("tenant-a")?;
    let all = fixture.rows(&key).await?;
    let store = MemoryArchiveStore::new();
    let archive = fixture.archive(ArchiveStores::One(store.clone())).await?;

    let done = archive.archive_chains().await?;
    assert_eq!((done.segments, done.entries), (3, 4));
    assert_eq!(fixture.assert_all_kept(&key, &store, &all).await?, 4);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn billing_entries_leave_only_with_two_copies() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.append("tenant-a", &purchase()?, OLD_DAYS).await?;
    let key = key("tenant-a", AuditChain::Billing)?;
    let all = fixture.rows(&key).await?;
    let first = MemoryArchiveStore::new();

    let one = fixture.archive(ArchiveStores::One(first.clone())).await?;
    assert_eq!(one.archive_chains().await?.segments, 0);
    assert_eq!(fixture.rows(&key).await?, all);

    let unreachable = MemoryArchiveStore::new();
    unreachable.set_reachable(false);
    let two = fixture
        .archive(ArchiveStores::Two {
            first: first.clone(),
            second: unreachable,
        })
        .await?;
    assert!(two.archive_chains().await.is_err());
    assert_eq!(fixture.rows(&key).await?, all);

    let second = MemoryArchiveStore::new();
    let two = fixture
        .archive(ArchiveStores::Two {
            first: first.clone(),
            second: second.clone(),
        })
        .await?;
    assert_eq!(two.archive_chains().await?.segments, 1);
    assert_eq!(fixture.rows(&key).await?, []);
    assert_eq!(fixture.archived(&key, &first).await?, all);
    assert_eq!(fixture.archived(&key, &second).await?, all);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn the_same_store_twice_is_not_two_copies() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.append("tenant-a", &purchase()?, OLD_DAYS).await?;
    let key = key("tenant-a", AuditChain::Billing)?;
    let all = fixture.rows(&key).await?;
    let store = MemoryArchiveStore::new();
    let archive = fixture
        .archive(ArchiveStores::Two {
            first: store.clone(),
            second: store,
        })
        .await?;

    let refused = archive.archive_chains().await;
    assert!(
        matches!(refused, Err(AuditArchiveError::SameStore)),
        "{refused:?}"
    );
    assert_eq!(fixture.rows(&key).await?, all);
    assert_eq!(fixture.statuses().await?, ["abandoned"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_broken_chain_waits_and_does_not_stop_the_others() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.append("tenant-a", &login(1), OLD_DAYS + 1).await?;
    let good = fixture.mixed_chain("tenant-b").await?;
    fixture
        .unguarded(
            "baukit_audit_entries",
            "UPDATE baukit_audit_entries SET occurred_at = occurred_at - interval '1 hour' \
             WHERE tenant_id = 'tenant-a'",
        )
        .await?;
    let broken = fixture.rows(&main_of("tenant-a")?).await?;
    let store = MemoryArchiveStore::new();
    let archive = fixture.archive(ArchiveStores::One(store.clone())).await?;

    let done = archive.archive_chains().await?;
    assert_eq!((done.segments, done.held_back), (1, 1));
    assert_eq!(fixture.rows(&main_of("tenant-a")?).await?, broken);
    assert_eq!(
        fixture
            .assert_all_kept(&main_of("tenant-b")?, &store, &good)
            .await?,
        4
    );

    let again = archive.archive_chains().await?;
    assert_eq!((again.segments, again.held_back), (0, 0));
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_archive_without_its_migration_or_with_short_retention_does_not_open() -> TestResult {
    let fixture = Fixture::new().await?;
    let short = RetentionPolicy::default().with_days(DataClass::Security, 99)?;
    let stores = ArchiveStores::One(MemoryArchiveStore::new());
    let refused = AuditArchive::open(fixture.pool.clone(), stores.clone(), &short).await;
    assert!(matches!(
        refused,
        Err(AuditArchiveError::RetentionTooShort(_))
    ));

    sqlx::raw_sql("DROP TRIGGER baukit_audit_archive_anchor_guard ON baukit_audit_heads")
        .execute(&fixture.pool)
        .await?;
    let refused = fixture.archive(stores.clone()).await;
    assert!(matches!(
        refused,
        Err(AuditArchiveError::MissingMigration(_))
    ));

    sqlx::raw_sql(
        "DROP TRIGGER baukit_audit_archive_follow_head ON baukit_audit_heads; \
         DROP TABLE baukit_audit_archived_consents, baukit_audit_archive_objects, \
           baukit_audit_archive_segments, baukit_audit_archive_chains;",
    )
    .execute(&fixture.pool)
    .await?;
    let refused = fixture.archive(stores).await;
    assert!(matches!(
        refused,
        Err(AuditArchiveError::MissingMigration(_))
    ));

    fixture
        .append("tenant-a", &consent(ConsentChange::Granted, 1)?, 2)
        .await?;
    fixture.append("tenant-a", &erased(1), 1).await?;
    assert_eq!(
        fixture
            .rows(&key("tenant-a", AuditChain::Consent)?)
            .await?
            .len(),
        2
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn an_erasure_ends_a_consent_that_is_already_in_the_archive() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture
        .append("tenant-a", &consent(ConsentChange::Granted, 1)?, OLD_DAYS)
        .await?;
    let key = key("tenant-a", AuditChain::Consent)?;
    let archive = fixture
        .archive(ArchiveStores::One(MemoryArchiveStore::new()))
        .await?;
    assert_eq!(archive.archive_chains().await?.segments, 1);
    assert_eq!(fixture.rows(&key).await?, []);
    assert_eq!(fixture.consent_end(&key).await?, None);

    fixture.append("tenant-a", &erased(1), OLD_DAYS - 1).await?;
    assert_eq!(fixture.rows(&key).await?.len(), 1);
    archive.archive_chains().await?;
    assert_eq!(
        fixture.consent_end(&key).await?,
        Some(fixture.days_ago(OLD_DAYS - 1))
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_consent_and_its_end_in_one_segment_find_each_other() -> TestResult {
    let fixture = Fixture::new().await?;
    let steps = [
        (ConsentChange::Granted, OLD_DAYS),
        (ConsentChange::Withdrawn, OLD_DAYS - 2),
        (ConsentChange::Granted, OLD_DAYS - 3),
    ];
    for (change, days_ago) in steps {
        fixture
            .append("tenant-a", &consent(change, 1)?, days_ago)
            .await?;
    }
    let archive = fixture
        .archive(ArchiveStores::One(MemoryArchiveStore::new()))
        .await?;
    assert_eq!(archive.archive_chains().await?.segments, 1);

    let ends: Vec<Option<SqlxTimestamp>> =
        sqlx::query_scalar("SELECT ended_at FROM baukit_audit_archived_consents ORDER BY seq")
            .fetch_all(&fixture.pool)
            .await?;
    let ends: Vec<_> = ends
        .into_iter()
        .map(|end| end.map(SqlxTimestamp::to_jiff))
        .collect();
    let withdrawn = Some(fixture.days_ago(OLD_DAYS - 2));
    assert_eq!(ends, [withdrawn, withdrawn, None]);
    Ok(())
}

/// A consent of version 1 lies in the main chain, and the withdrawal in the consent chain.
#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn a_consent_of_version_1_ends_whichever_chain_leaves_first() -> TestResult {
    let fixture = Fixture::new().await?;
    let stores = ArchiveStores::One(MemoryArchiveStore::new());
    let orders = [
        ("ending-first", [AuditChain::Consent, AuditChain::Main]),
        ("consent-first", [AuditChain::Main, AuditChain::Consent]),
    ];
    for (tenant, order) in orders {
        let main = main_of(tenant)?;
        let granted = consent(ConsentChange::Granted, 1)?;
        let old = chain_of(&main, [(granted, 1, fixture.days_ago(OLD_DAYS))])?;
        assert_eq!(old[0].data_class, DataClass::Privacy);
        fixture.insert(&main, &old).await?;
        let withdrawn = consent(ConsentChange::Withdrawn, 1)?;
        fixture.append(tenant, &withdrawn, OLD_DAYS - 5).await?;
        for chain in order {
            let done = archive_batch(
                &fixture.tables,
                &stores,
                &SystemClock,
                &key(tenant, chain)?,
                BATCH_ROWS,
            )
            .await?;
            assert!(
                matches!(done, ChainOutcome::Stored(_)),
                "{tenant}: {done:?}"
            );
        }
        let end = fixture.days_ago(OLD_DAYS - 5);
        assert_eq!(fixture.consent_end(&main).await?, Some(end), "{tenant}");
    }
    Ok(())
}

/// Prints how long appends of a tenant wait while a run records its segment and deletes the entries.
#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn measure_how_long_a_batch_holds_the_chain() -> TestResult {
    let fixture = Fixture::new().await?;
    let stores = ArchiveStores::One(MemoryArchiveStore::new());
    let start = fixture.days_ago(OLD_DAYS);
    for rows in [1_000_i64, 5_000, 20_000, 50_000] {
        for consents in [false, true] {
            let key = main_of(&format!("tenant-{rows}-{consents}"))?;
            let mut events = Vec::new();
            for step in 0..rows {
                let event = if consents {
                    consent(
                        ConsentChange::Granted,
                        u128::from(step.unsigned_abs() % 1_000),
                    )?
                } else {
                    login(1)
                };
                events.push((event, 1, start + SignedDuration::from_secs(step)));
            }
            fixture.insert(&key, &chain_of(&key, events)?).await?;
            sqlx::query("VACUUM ANALYZE baukit_audit_entries")
                .execute(&fixture.pool)
                .await?;
            let run = ChainRun::begin(&fixture.tables, &stores, &SystemClock, &key)
                .await?
                .ok_or("busy")?;
            let segment = run.read(rows).await?.ok_or("nothing to archive")?;
            let objects = segment.encode()?;
            run.write(&objects).await?;
            let started = Instant::now();
            let done = run.commit(&segment, &objects).await?;
            let locked = started.elapsed();
            assert_eq!(done, ChainOutcome::Stored(rows.unsigned_abs()));
            println!("{rows} entries, consents {consents}: the last transaction took {locked:?}");
        }
    }
    Ok(())
}
