#![cfg(test)]
#[path = "support/postgres_database.rs"]
mod postgres_database;
#[path = "support/profiles_product.rs"]
mod profiles_product;

use std::{error::Error, ffi::OsString, path::Path};

use baukit_audit::NoAuditEvents;
use baukit_config::{Environment, Secret};
use baukit_core::{
    capture::{CASSETTE_FORMAT, Cassette, CassetteHeader},
    clock::Timestamp,
};
use baukit_erasure::{
    CassetteErasure, ErasureService, ErasureState, ErasureStore, IdentityRetention,
    NoAccountDeleter, ProductErasure, test_support::started_memory_store,
};
use baukit_http::capture::{CaptureConfig, CaptureLayer};
use baukit_jobs::MemoryJobStore;
use postgres_database::database;
use profiles_product::Product;

const KEY: &str = "0123456789abcdef0123456789abcdef-test-key";

fn record(layer: &CaptureLayer, request_id: &str, subject: &str) -> Result<(), Box<dyn Error>> {
    layer.store().write(&Cassette {
        header: CassetteHeader {
            format: CASSETTE_FORMAT,
            baukit_version: "test".to_owned(),
            key_id: layer.redactor().key_id().to_owned(),
            request_id: request_id.to_owned(),
            subject_hash: Some(layer.redactor().keyed_hash(subject.as_bytes())),
            recorded_at: Timestamp::now(),
            clock: Vec::new(),
        },
        entries: Vec::new(),
    })?;
    Ok(())
}

fn capture_in(directory: &Path) -> Result<CaptureLayer, Box<dyn Error>> {
    let config = CaptureConfig {
        capture: true,
        directory: directory.to_path_buf(),
        key: Some(Secret::new(KEY.to_owned())),
        ..CaptureConfig::default()
    };
    Ok(CaptureLayer::from_config(&config, Environment::Testing)?.ok_or("capture is on")?)
}

fn cassettes_in(directory: &Path) -> Result<Vec<OsString>, std::io::Error> {
    std::fs::read_dir(directory)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect()
}

struct LinkedLogin;

impl<U: Send> ProductErasure<U> for LinkedLogin {
    async fn erase(&self, _work: &mut U, _subject: &str) -> Result<(), sqlx::Error> {
        Ok(())
    }

    async fn further_subjects(
        &self,
        _work: &mut U,
        _subject: &str,
    ) -> Result<Vec<String>, sqlx::Error> {
        Ok(vec!["alice-linked".to_owned()])
    }
}

#[tokio::test]
async fn a_linked_login_is_fenced_and_loses_its_cassettes() -> Result<(), Box<dyn Error>> {
    for captures in [false, true] {
        let directory = tempfile::tempdir()?;
        let layer = capture_in(directory.path())?;
        record(&layer, "alice-1", "alice")?;
        record(&layer, "linked-1", "alice-linked")?;
        record(&layer, "bob-1", "bob")?;
        let service = ErasureService::<NoAccountDeleter, NoAuditEvents, _>::new(
            started_memory_store(MemoryJobStore::new()).await?,
            IdentityRetention::Retain,
        )?;
        let product = CassetteErasure::new(LinkedLogin, captures.then_some(layer));
        service
            .erase("alice", None, "linked-login-key-01", &product)
            .await?;
        assert!(service.store().is_fenced("alice-linked", None).await?);
        if captures {
            assert_eq!(cassettes_in(directory.path())?, ["bob-1.ndjson"]);
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn erasure_deletes_the_subjects_cassettes_with_its_rows() -> Result<(), Box<dyn Error>> {
    let (_container, pool, store) = database().await?;
    let directory = tempfile::tempdir()?;
    let layer = capture_in(directory.path())?;
    record(&layer, "alice-1", "alice")?;
    record(&layer, "alice-2", "alice")?;
    record(&layer, "bob-1", "bob")?;

    let service =
        baukit_erasure::ErasureService::new(store, IdentityRetention::<NoAccountDeleter>::Retain)?;
    let product = CassetteErasure::new(Product, Some(layer));
    let outcome = service
        .erase("alice", None, "cassette-erasure-key", &product)
        .await?;
    assert_eq!(outcome.status, ErasureState::Completed);
    let profiles: i64 = sqlx::query_scalar("SELECT count(*) FROM profiles")
        .fetch_one(&pool)
        .await?;
    assert_eq!(profiles, 1);
    assert_eq!(cassettes_in(directory.path())?, ["bob-1.ndjson"]);
    Ok(())
}
