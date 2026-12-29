//! Docker-gated tests of how a run ends archived consents: the same ends as the plain rule, and work that
//! follows the batch and not the size of the tables.

use std::time::{Duration, Instant};

use baukit_core::clock::SystemClock;
use jiff::SignedDuration;
use serde_json::Value;
use sqlx::{AssertSqlSafe, postgres::PgPoolOptions};

use super::*;
use crate::{
    ConsentChange, MemoryArchiveStore,
    archive_job::{
        chain_run::{ChainOutcome, ChainRun},
        fixture::{
            Fixture, OLD_DAYS, TestResult, chain_of, consent, erased, key, login, main_of, one,
        },
        limits::BATCH_ROWS,
    },
};

/// `consent_end!` written down for the archived consents: every consent looks at every later entry.
const END_BY_RULE: &str = "\
WITH ending AS ( \
    SELECT tenant_id, seq, subject, event_type, payload->>'purpose' AS purpose, occurred_at \
    FROM baukit_audit_entries \
    WHERE tenant_id IN ($1, $2) AND event_type IN ('consent_changed', 'subject_erased') \
      AND subject IN (SELECT subject FROM baukit_audit_archived_consents \
                      WHERE tenant_id = $3 AND seq BETWEEN $4 AND $5) \
    UNION ALL \
    SELECT tenant_id, seq, subject, event_type, purpose, occurred_at \
    FROM baukit_audit_archived_consents \
    WHERE tenant_id IN ($1, $2) \
      AND subject IN (SELECT subject FROM baukit_audit_archived_consents \
                      WHERE tenant_id = $3 AND seq BETWEEN $4 AND $5)) \
UPDATE baukit_audit_archived_consents AS entry \
SET ended_at = CASE entry.change WHEN 'withdrawn' THEN entry.occurred_at ELSE LEAST(entry.ended_at, ( \
    SELECT min(later.occurred_at) FROM ending AS later \
    WHERE later.subject = entry.subject \
      AND ((later.tenant_id = entry.tenant_id AND later.seq > entry.seq) \
        OR (entry.data_class = 'privacy' AND later.tenant_id = $2) \
        OR (entry.data_class <> 'privacy' AND later.tenant_id = $1 \
          AND later.event_type = 'subject_erased' AND later.occurred_at >= entry.occurred_at)) \
      AND (later.event_type = 'subject_erased' OR later.purpose = entry.purpose))) END \
WHERE entry.tenant_id IN ($1, $2) AND entry.event_type = 'consent_changed' \
  AND entry.subject IN (SELECT subject FROM baukit_audit_archived_consents \
                        WHERE tenant_id = $3 AND seq BETWEEN $4 AND $5)";

const PERSONS: i64 = 1_000;
/// A full batch with consents takes about 0.3 seconds on a workstation.
const LONGEST_LOCK: Duration = Duration::from_secs(5);

fn person(number: i64) -> u128 {
    u128::from(number.unsigned_abs())
}

/// Decisions and erasures of a few people in both chains, so that ends lie in the batch, in the rows behind
/// it, in the other chain and in an earlier batch.
async fn fill_both_chains(fixture: &Fixture, tenant: &str) -> TestResult {
    let start = fixture.days_ago(OLD_DAYS);
    for (chain, version, shift) in [
        (AuditChain::Main, 1, 0),
        (AuditChain::Consent, crate::EVENT_VERSION, 30),
    ] {
        let key = key(tenant, chain)?;
        let mut events = Vec::new();
        for step in 0..600_i64 {
            let who = person((step * 7 + shift) % 23);
            let event = match (step * 13 + shift) % 11 {
                0 => erased(who),
                1..=3 => consent(ConsentChange::Withdrawn, who)?,
                _ => consent(ConsentChange::Granted, who)?,
            };
            let at = start + SignedDuration::from_secs(step * 60 + shift);
            events.push((event, version, at));
        }
        fixture.insert(&key, &chain_of(&key, events)?).await?;
    }
    Ok(())
}

async fn ends(fixture: &Fixture) -> Result<Vec<(String, i64, Option<SqlxTimestamp>)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT tenant_id, seq, ended_at FROM baukit_audit_archived_consents \
         WHERE event_type = 'consent_changed' ORDER BY tenant_id, seq",
    )
    .fetch_all(&fixture.pool)
    .await
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn every_batch_ends_the_same_consents_as_the_plain_rule() -> TestResult {
    let fixture = Fixture::new().await?;
    fill_both_chains(&fixture, "tenant-a").await?;
    let (main, consents) = (main_of("tenant-a")?, key("tenant-a", AuditChain::Consent)?);
    for (key, rows) in [
        (&main, 200),
        (&consents, 350),
        (&main, 300),
        (&consents, 250),
        (&main, 100),
    ] {
        let segment = fixture
            .tables
            .read(key, Uuid::now_v7(), rows)
            .await?
            .ok_or("nothing to archive")?;
        let (first, last) = seq_range(&segment)?;
        let mut connection = fixture.pool.begin().await?;
        record_consents(&mut connection, key, &segment).await?;
        connection.commit().await?;
        let ended = ends(&fixture).await?;
        assert!(ended.iter().any(|(_, _, at)| at.is_some()));

        sqlx::query(END_BY_RULE)
            .bind(main.text())
            .bind(consents.text())
            .bind(key.text())
            .bind(first)
            .bind(last)
            .execute(&fixture.pool)
            .await?;
        assert_eq!(ends(&fixture).await?, ended, "{} from {first}", key.text());

        let mut connection = fixture.pool.begin().await?;
        delete_entries(&mut connection, key, &segment).await?;
        connection.commit().await?;
    }
    Ok(())
}

/// 500,000 archived consents and as many entries in 500 other tenants, and 50,000 of each in `tenant`.
async fn enlarge(fixture: &Fixture, tenant: &str) -> TestResult {
    sqlx::raw_sql(AssertSqlSafe(format!(
        "INSERT INTO baukit_audit_heads (tenant_id, seq, hash, anchor_seq, anchor_prev_hash) \
         SELECT name, 0, zero, 1, zero FROM (SELECT 'other-' || n AS name, \
           decode(repeat('00', 32), 'hex') AS zero FROM generate_series(0, 499) n \
           UNION ALL SELECT '{tenant}#consent', decode(repeat('00', 32), 'hex')) AS head; \
         INSERT INTO baukit_audit_entries (tenant_id, seq, occurred_at, data_class, event_type, \
           event_version, subject, payload, payload_digest, prev_hash, hash) \
         SELECT CASE WHEN n < 500000 THEN 'other-' || n % 500 ELSE '{tenant}#consent' END, n + 1, now(), \
           'consent', 'consent_changed', 2, md5(n::text)::uuid, \
           '{{\"purpose\": \"analytics\", \"change\": \"granted\"}}'::jsonb, zero, zero, zero \
         FROM generate_series(0, 549999) n, (SELECT decode(repeat('00', 32), 'hex') AS zero) AS hash; \
         INSERT INTO baukit_audit_archived_consents \
           (tenant_id, seq, subject, event_type, data_class, purpose, change, occurred_at) \
         SELECT CASE WHEN n < 500000 THEN 'other-' || n % 500 ELSE '{tenant}#consent' END, n + 1, \
           md5(n::text)::uuid, 'consent_changed', 'consent', 'analytics', 'granted', \
           now() - interval '200 days' FROM generate_series(0, 549999) n; \
         ANALYZE baukit_audit_heads, baukit_audit_entries, baukit_audit_archive_chains, \
           baukit_audit_archived_consents"
    )))
    .execute(&fixture.pool)
    .await?;
    Ok(())
}

/// Fills a chain with old entries, `PERSONS` people taking turns.
async fn fill(fixture: &Fixture, key: &ChainKey, rows: i64, consents: bool) -> TestResult {
    let start = fixture.days_ago(OLD_DAYS);
    let mut events = Vec::new();
    for step in 0..rows {
        let event = if consents {
            consent(ConsentChange::Granted, person(step % PERSONS))?
        } else {
            login(1)
        };
        events.push((event, 1, start + SignedDuration::from_secs(step)));
    }
    fixture.insert(key, &chain_of(key, events)?).await?;
    sqlx::query("VACUUM ANALYZE baukit_audit_entries")
        .execute(&fixture.pool)
        .await?;
    Ok(())
}

fn scans<'a>(plan: &'a Value, found: &mut Vec<&'a Value>) {
    if plan["Relation Name"].is_string() || plan["Index Name"].is_string() {
        found.push(plan);
    }
    for child in plan["Plans"].as_array().into_iter().flatten() {
        scans(child, found);
    }
}

/// How many rows the scans of the plan read, also those a filter dropped.
fn rows_read(plan: &Value) -> f64 {
    let mut found = Vec::new();
    scans(plan, &mut found);
    found
        .iter()
        .filter(|node| node["Node Type"] != "ModifyTable")
        .map(|node| {
            let number = |name: &str| node[name].as_f64().unwrap_or_default();
            (number("Actual Rows")
                + number("Rows Removed by Filter")
                + number("Rows Removed by Index Recheck"))
                * number("Actual Loops")
        })
        .sum()
}

/// Prints the plans of a last transaction and returns the one of `END_CONSENTS`. Changes nothing.
async fn explain(
    fixture: &Fixture,
    key: &ChainKey,
    case: &str,
) -> Result<Value, Box<dyn std::error::Error>> {
    let segment = fixture
        .tables
        .read(key, Uuid::now_v7(), BATCH_ROWS)
        .await?
        .ok_or("nothing to archive")?;
    let (first, last) = seq_range(&segment)?;
    let subjects = consent_subjects(&segment);
    let mut plan = Value::Null;
    for (name, end) in [("one pass", END_CONSENTS), ("plain rule", END_BY_RULE)] {
        let mut transaction = fixture.pool.begin().await?;
        let recorded: Vec<String> = sqlx::query_scalar(AssertSqlSafe(format!(
            "EXPLAIN (ANALYZE, BUFFERS) {RECORD_CONSENTS}"
        )))
        .bind(key.text())
        .bind(first)
        .bind(last)
        .fetch_all(&mut *transaction)
        .await?;
        println!("== {case}, record\n{}", recorded.join("\n"));
        for format in ["TEXT", "JSON"] {
            let mut attempt = sqlx::Acquire::begin(&mut *transaction).await?;
            let sql = format!("EXPLAIN (ANALYZE, BUFFERS, FORMAT {format}) {end}");
            let query = sqlx::query(AssertSqlSafe(sql))
                .bind(AuditChain::Main.key(&key.tenant))
                .bind(AuditChain::Consent.key(&key.tenant))
                .bind(key.text())
                .bind(first)
                .bind(last);
            let query = if end == END_CONSENTS {
                query.bind(&subjects)
            } else {
                query
            };
            let rows = query.fetch_all(&mut *attempt).await?;
            if format == "TEXT" {
                println!("== {case}, end, {name}");
                for row in &rows {
                    println!("{}", row.try_get::<String, _>(0)?);
                }
            } else if end == END_CONSENTS {
                plan = rows.first().ok_or("no plan")?.try_get(0)?;
            }
            attempt.rollback().await?;
        }
        transaction.rollback().await?;
    }
    Ok(plan[0]["Plan"].clone())
}

#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn ending_consents_reads_the_batch_and_not_the_tables() -> TestResult {
    let fixture = Fixture::new().await?;
    let key = main_of("tenant-a")?;
    fill(&fixture, &key, BATCH_ROWS, true).await?;
    explain(&fixture, &key, "small tables").await?;
    enlarge(&fixture, "tenant-a").await?;

    let plan = explain(&fixture, &key, "large tables").await?;

    let read = rows_read(&plan);
    let batch = f64::from(i32::try_from(BATCH_ROWS)?);
    assert!(read <= 6.0 * batch, "{read} rows for {batch}: {plan:#}");
    Ok(())
}

/// Closes `pool`, waits until the server knows the statistics of all its sessions, and returns how many rows
/// full scans of the tables of the log and the archive have read so far.
async fn rows_of_full_scans(fixture: &Fixture, pool: &PgPool) -> Result<i64, sqlx::Error> {
    pool.close().await;
    let reader = PgPoolOptions::new()
        .max_connections(1)
        .connect(fixture.url())
        .await?;
    for _ in 0..500 {
        let others: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM pg_stat_activity WHERE backend_type = 'client backend' \
               AND datname = current_database() AND pid <> pg_backend_pid())",
        )
        .fetch_one(&reader)
        .await?;
        if !others {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    sqlx::query_scalar(
        "SELECT coalesce(sum(seq_tup_read), 0)::bigint FROM pg_stat_user_tables \
         WHERE relname IN ('baukit_audit_entries', 'baukit_audit_archived_consents')",
    )
    .fetch_one(&reader)
    .await
}

/// Prints how long appends of a tenant wait while a run records its segment and deletes the entries. Every
/// case has a database of its own. A full batch has to stay under [`LONGEST_LOCK`] and may read no large table
/// from end to end.
#[tokio::test]
#[ignore = "requires Docker; mandatory in the full local gate"]
async fn measure_how_long_a_batch_holds_the_chain() -> TestResult {
    let mut cases = Vec::new();
    for rows in [1_000_i64, BATCH_ROWS, 20_000, 50_000] {
        cases.extend([(rows, false, false), (rows, true, false)]);
    }
    cases.extend([(BATCH_ROWS, false, true), (BATCH_ROWS, true, true)]);
    for (rows, consents, large) in cases {
        let fixture = Fixture::new().await?;
        let key = main_of("tenant-a")?;
        fill(&fixture, &key, rows, consents).await?;
        if large {
            enlarge(&fixture, "tenant-a").await?;
        }
        let before = rows_of_full_scans(&fixture, &fixture.pool).await?;
        let pool = PgPool::connect(fixture.url()).await?;
        let locked = time_of_commit(&pool, &key, rows).await?;
        let scanned = rows_of_full_scans(&fixture, &pool).await? - before;
        println!(
            "{rows} entries, consents {consents}, large tables {large}: the last transaction took \
             {locked:?}, full scans read {scanned} rows"
        );
        assert!(rows > BATCH_ROWS || locked < LONGEST_LOCK, "{locked:?}");
        assert!(!large || scanned <= 10 * BATCH_ROWS, "{scanned}");
    }
    Ok(())
}

/// Archives `rows` entries and returns how long the last transaction took.
async fn time_of_commit(
    pool: &PgPool,
    key: &ChainKey,
    rows: i64,
) -> Result<Duration, Box<dyn std::error::Error>> {
    let tables = ArchiveTables::open(pool.clone()).await?;
    let stores = one(&MemoryArchiveStore::new());
    let run = ChainRun::begin(&tables, &stores, &SystemClock, key)
        .await?
        .ok_or("busy")?;
    let segment = run.read(rows).await?.ok_or("nothing to archive")?;
    let objects = segment.encode()?;
    run.write(&objects).await?;
    let started = Instant::now();
    let done = run.commit(&segment, &objects).await?;
    let locked = started.elapsed();
    assert_eq!(done, ChainOutcome::Stored(rows.unsigned_abs()));
    Ok(locked)
}
