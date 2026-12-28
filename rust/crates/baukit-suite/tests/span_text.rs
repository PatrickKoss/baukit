//! What the span of a failed call says about its error: the cause, and no value of a row or payload.

use std::{error::Error, sync::Arc};

use baukit_erasure::{PgUnitOfWork, ProductErasure};
use baukit_jobs::{JobStore, PostgresJobStore};
use baukit_ratelimit::{Quota, RateLimitDecision, RateLimitStore, RateLimitStoreError};
use baukit_suite::{
    adapters::postgres::{PostgresSuiteErasure, PostgresSuiteLinkStore, SuiteErasureOwnerLookup},
    domain::{ExchangeRequest, InboundValidationError, PayloadCatalog, PayloadError},
    ports::{DeliveryLease, SuiteLinkStore, SuiteStoreError},
    services::SuiteServiceError,
};
use baukit_test::{TraceCapture, rejected_value_error};
use jiff::Timestamp;
use serde_json::{Map, Value, json};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::{
    database_failure::suite,
    delivery_withheld::{delivery_job, idle_link, outbox},
};

const VALUE: &str = "a private note";
const CATALOG: &str = include_str!("../../../../fixtures/suite-events/v1/catalog.json");

type TestResult = Result<(), Box<dyn Error>>;

fn lines_without_value(capture: &TraceCapture) -> Vec<String> {
    let lines: Vec<_> = capture
        .log_lines()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert!(lines.iter().all(|line| !line.contains(VALUE)), "{lines:#?}");
    lines
}

fn count(lines: &[String], text: &str) -> usize {
    lines.iter().filter(|line| line.contains(text)).count()
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_link_row_that_does_not_parse_names_its_column_and_no_text() -> TestResult {
    let (_container, pool) = outbox().await?;
    let id = idle_link(&pool, Timestamp::now()).await?;
    sqlx::raw_sql(
        "DO $$ DECLARE name text; BEGIN
           FOR name IN SELECT conname FROM pg_constraint
             WHERE conrelid = 'suite_links'::regclass AND contype = 'c'
           LOOP EXECUTE format('ALTER TABLE suite_links DROP CONSTRAINT %I', name); END LOOP;
         END $$;
         UPDATE suite_links SET status = 'a private note';",
    )
    .execute(&pool)
    .await?;
    let store = PostgresSuiteLinkStore::new(pool);
    let capture = TraceCapture::install();

    let refused = store.find_link(id).await;

    assert!(matches!(refused, Err(SuiteStoreError::InvalidData(_))));
    let lines = lines_without_value(&capture);
    assert_eq!(
        count(&lines, &format!("column status of suite link {id}")),
        1
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_job_whose_link_id_does_not_parse_is_named_without_its_text() -> TestResult {
    const WORKER: &str = "suite-worker";
    let (_container, pool) = outbox().await?;
    let jobs = PostgresJobStore::new(pool.clone());
    let new = delivery_job(Uuid::now_v7())?;
    let job_type = new.job_type.clone();
    let id = jobs.enqueue(new).await?.job.id;
    sqlx::query(
        "UPDATE job_outbox SET payload = jsonb_set(payload, '{link_id}', to_jsonb($1::text))",
    )
    .bind(VALUE)
    .execute(&pool)
    .await?;
    let now = Timestamp::now();
    let lease_for = std::time::Duration::from_secs(30);
    let claimed = jobs
        .claim(WORKER, &[job_type.as_str()], now, lease_for)
        .await?
        .ok_or("no job to claim")?;
    let lease = DeliveryLease {
        job_id: id,
        worker_id: WORKER.to_owned(),
        attempt: claimed.attempts,
    };
    let store = PostgresSuiteLinkStore::new(pool);
    let capture = TraceCapture::install();

    let refused = store.withhold_delivery(&lease, now).await;

    assert!(matches!(refused, Err(SuiteStoreError::InvalidData(_))));
    let lines = lines_without_value(&capture);
    assert_eq!(
        count(&lines, &format!("payload field link_id of job {id}")),
        1
    );
    Ok(())
}

struct Owner(bool);

impl SuiteErasureOwnerLookup for Owner {
    async fn owner(&self, _: &str) -> Result<Option<Uuid>, sqlx::Error> {
        Ok(None)
    }

    async fn owner_in_transaction(
        &self,
        _: &mut PgConnection,
        _: &str,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        if self.0 {
            Ok(None)
        } else {
            Err(rejected_value_error(VALUE))
        }
    }

    async fn lock_owner_in_transaction(
        &self,
        _: &mut PgConnection,
        _: Uuid,
    ) -> Result<(), sqlx::Error> {
        Ok(())
    }
}

struct RefusedProduct;

impl ProductErasure for RefusedProduct {
    async fn erase(&self, _: &mut PgUnitOfWork, _: &str) -> Result<(), sqlx::Error> {
        Err(rejected_value_error(VALUE))
    }

    async fn further_subjects(
        &self,
        _: &mut PgUnitOfWork,
        _: &str,
    ) -> Result<Vec<String>, sqlx::Error> {
        Err(rejected_value_error(VALUE))
    }
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn a_failed_erasure_keeps_its_sqlstate_and_logs_no_value() -> TestResult {
    let (_container, pool) = outbox().await?;
    for known_to_owners in [false, true] {
        let erasure = PostgresSuiteErasure::new(
            PostgresSuiteLinkStore::new(pool.clone()),
            Arc::new(Owner(known_to_owners)),
            Arc::new(RefusedProduct),
        );
        let mut work = PgUnitOfWork::new(pool.begin().await?);
        let capture = TraceCapture::install();
        let refused = [
            erasure.erase(&mut work, "alice").await.err(),
            erasure.further_subjects(&mut work, "alice").await.err(),
        ];
        assert_eq!(count(&lines_without_value(&capture), "SQLSTATE 22P02"), 2);
        for error in refused {
            let error = error.ok_or("the erasure passed")?;
            let code = error.as_database_error().and_then(|error| error.code());
            assert_eq!(code.as_deref(), Some("22P02"));
        }
    }
    Ok(())
}

struct RefusedLimiter;

impl RateLimitStore for RefusedLimiter {
    async fn check_and_consume(
        &self,
        _: &str,
        _: Quota,
    ) -> Result<RateLimitDecision, RateLimitStoreError> {
        Err(RateLimitStoreError::new(rejected_value_error(VALUE)))
    }
}

#[tokio::test]
async fn a_failed_rate_limiter_logs_its_cause_once() -> TestResult {
    let pool = PgPool::connect_lazy("postgres://suite:suite@127.0.0.1:1/suite")?;
    let api = suite("alpha", "beta", pool, Arc::new(RefusedLimiter))?.api();
    let malformed = ExchangeRequest {
        client: "beta".to_owned(),
        code: String::new(),
        code_verifier: String::new(),
        initiator_link_id: Uuid::now_v7(),
        link_secret: String::new(),
        initiator_subject: String::new(),
        initiator_suite_subject: None,
        initiator_display_name: None,
    };
    let capture = TraceCapture::install();

    let refused = api.links.exchange(malformed, Timestamp::now()).await;

    assert!(matches!(refused, Err(SuiteServiceError::RateLimiter)));
    let lines = lines_without_value(&capture);
    assert_eq!(count(&lines, "suite rate limiter failed"), 1, "{lines:#?}");
    assert_eq!(count(&lines, "SQLSTATE 22P02"), 1, "{lines:#?}");
    Ok(())
}

#[tracing::instrument(skip_all, err(level = "warn"))]
fn receive(error: PayloadError) -> Result<(), SuiteServiceError> {
    Err(InboundValidationError::from(error).into())
}

#[test]
fn a_payload_that_the_catalog_refuses_is_logged_without_its_text() -> TestResult {
    let catalog = PayloadCatalog::from_json(CATALOG)?;
    let payload = |key: &str, value: Value| Map::from_iter([(key.to_owned(), value)]);
    let known = "beta.activity.completed";
    let refused = [
        catalog.validate(VALUE, Map::new()),
        catalog.validate(known, payload(VALUE, json!(1))),
        catalog.validate(known, payload("aPrivateNote", json!(1))),
        catalog.validate(known, payload("aPrivateNote", Value::Null)),
    ];
    for refused in refused {
        let error = refused.err().ok_or("the catalog took the payload")?;
        let kind = error.to_string();
        let capture = TraceCapture::install();
        drop(receive(error));
        let lines = lines_without_value(&capture);
        assert_eq!(count(&lines, &kind), 1, "{lines:#?}");
        assert_eq!(count(&lines, "aPrivateNote"), 0, "{lines:#?}");
    }
    let capture = TraceCapture::install();
    drop(receive(PayloadError::InvalidPayload(VALUE.to_owned())));
    assert_eq!(
        count(&lines_without_value(&capture), "invalid typed payload"),
        1
    );
    Ok(())
}
