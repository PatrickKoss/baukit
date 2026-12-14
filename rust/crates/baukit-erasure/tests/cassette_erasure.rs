#![cfg(test)]
#[path = "support/postgres_database.rs"]
mod postgres_database;
#[path = "support/profiles_product.rs"]
mod profiles_product;

use std::error::Error;

use baukit_config::{Environment, Secret};
use baukit_core::{
    capture::{CASSETTE_FORMAT, Cassette, CassetteHeader},
    clock::Timestamp,
};
use baukit_erasure::{CassetteErasure, ErasureState, IdentityRetention, NoAccountDeleter};
use baukit_http::capture::{CaptureConfig, CaptureLayer};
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

#[tokio::test]
#[ignore = "requires Docker PostgreSQL"]
async fn erasure_deletes_the_subjects_cassettes_with_its_rows() -> Result<(), Box<dyn Error>> {
    let (_container, pool, store) = database().await?;
    let directory = tempfile::tempdir()?;
    let config = CaptureConfig {
        capture: true,
        directory: directory.path().to_path_buf(),
        key: Some(Secret::new(KEY.to_owned())),
        ..CaptureConfig::default()
    };
    let layer = CaptureLayer::from_config(&config, Environment::Testing)?.ok_or("capture is on")?;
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
    let left: Vec<_> = std::fs::read_dir(directory.path())?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<Result<_, _>>()?;
    assert_eq!(left, ["bob-1.ndjson"]);
    Ok(())
}
