use std::{fmt::Debug, ops::Range};

use bytes::Bytes;
use thiserror::Error;
use uuid::Uuid;

use crate::{ArchiveDigest, ArchiveError, ArchiveKey, ArchiveStore};

const OBJECT_BYTES: u32 = 100_000;
const MIDDLE: Range<u64> = 70_001..70_050;

/// A broken promise of the [`ArchiveStore`] contract.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[error("{scenario}: {detail}")]
pub struct ArchiveConformanceError {
    /// The scenario that failed.
    pub scenario: &'static str,
    /// What the store did instead.
    pub detail: String,
}

/// Runs every scenario of the [`ArchiveStore`] contract against `store`.
///
/// Each scenario uses a random key and deletes it on success, so the store may hold other objects.
///
/// # Errors
///
/// Returns the first [`ArchiveConformanceError`] found.
pub async fn check_archive_store_conformance(
    store: &impl ArchiveStore,
) -> Result<(), ArchiveConformanceError> {
    reads_back_what_it_stored(store).await?;
    reads_exactly_the_range(store).await?;
    keeps_the_first_object_of_a_key(store).await?;
    reports_an_absent_object(store).await?;
    deletes_twice(store).await?;
    refuses_empty_input(store).await?;
    refuses_a_wrong_digest(store).await
}

async fn reads_back_what_it_stored(
    store: &impl ArchiveStore,
) -> Result<(), ArchiveConformanceError> {
    const SCENARIO: &str = "read back";
    let (key, body) = stored(store, SCENARIO).await?;
    let read = store.read_verified(&key, &ArchiveDigest::of(&body)).await;
    expect(
        SCENARIO,
        &read,
        matches!(&read, Ok(bytes) if *bytes == body),
    )?;
    remove(store, SCENARIO, &key).await
}

async fn reads_exactly_the_range(store: &impl ArchiveStore) -> Result<(), ArchiveConformanceError> {
    const SCENARIO: &str = "range";
    let (key, body) = stored(store, SCENARIO).await?;
    let length = u64::from(OBJECT_BYTES);
    for range in [0..1, MIDDLE, length - 1..length, 0..length] {
        let read = store.read_range(&key, range.clone()).await;
        let expected = slice(&body, &range);
        let exact = matches!(
            &read,
            Ok(part) if Some(part.bytes().as_ref()) == expected && part.object_length() == length
        );
        expect(SCENARIO, &read, exact)?;
    }
    for range in [length - 1..length + 1, length..length + 1] {
        let read = store.read_range(&key, range).await;
        expect(
            SCENARIO,
            &read,
            matches!(read, Err(ArchiveError::OutOfRange)),
        )?;
    }
    remove(store, SCENARIO, &key).await
}

async fn keeps_the_first_object_of_a_key(
    store: &impl ArchiveStore,
) -> Result<(), ArchiveConformanceError> {
    const SCENARIO: &str = "taken key";
    let (key, body) = stored(store, SCENARIO).await?;
    let second = store.put(&key, Bytes::from_static(b"second")).await;
    expect(
        SCENARIO,
        &second,
        matches!(second, Err(ArchiveError::AlreadyExists)),
    )?;
    let read = store.read_verified(&key, &ArchiveDigest::of(&body)).await;
    expect(SCENARIO, &read, read.is_ok())?;
    remove(store, SCENARIO, &key).await
}

async fn reports_an_absent_object(
    store: &impl ArchiveStore,
) -> Result<(), ArchiveConformanceError> {
    const SCENARIO: &str = "absent object";
    let key = new_key(SCENARIO)?;
    let read = store.read_range(&key, 0..1).await;
    expect(SCENARIO, &read, matches!(read, Err(ArchiveError::NotFound)))
}

async fn deletes_twice(store: &impl ArchiveStore) -> Result<(), ArchiveConformanceError> {
    const SCENARIO: &str = "delete twice";
    let (key, body) = stored(store, SCENARIO).await?;
    remove(store, SCENARIO, &key).await?;
    remove(store, SCENARIO, &key).await?;
    let read = store.read_verified(&key, &ArchiveDigest::of(&body)).await;
    expect(SCENARIO, &read, matches!(read, Err(ArchiveError::NotFound)))
}

async fn refuses_empty_input(store: &impl ArchiveStore) -> Result<(), ArchiveConformanceError> {
    const SCENARIO: &str = "empty input";
    let empty = store.put(&new_key(SCENARIO)?, Bytes::new()).await;
    expect(
        SCENARIO,
        &empty,
        matches!(empty, Err(ArchiveError::InvalidInput(_))),
    )?;
    let (key, _) = stored(store, SCENARIO).await?;
    let read = store.read_range(&key, 5..5).await;
    expect(
        SCENARIO,
        &read,
        matches!(read, Err(ArchiveError::InvalidInput(_))),
    )?;
    remove(store, SCENARIO, &key).await
}

async fn refuses_a_wrong_digest(store: &impl ArchiveStore) -> Result<(), ArchiveConformanceError> {
    const SCENARIO: &str = "wrong digest";
    let (key, body) = stored(store, SCENARIO).await?;
    let whole = ArchiveDigest::of(&body);
    let shorter = ArchiveDigest::of(&body.slice(..body.len() / 2));
    let longer = ArchiveDigest {
        length: whole.length + 1,
        ..whole
    };
    let changed = ArchiveDigest {
        sha256: ArchiveDigest::of(b"other").sha256,
        ..whole
    };
    for digest in [shorter, longer, changed] {
        let read = store.read_verified(&key, &digest).await;
        expect(
            SCENARIO,
            &read,
            matches!(read, Err(ArchiveError::DigestMismatch)),
        )?;
    }
    remove(store, SCENARIO, &key).await
}

async fn stored(
    store: &impl ArchiveStore,
    scenario: &'static str,
) -> Result<(ArchiveKey, Bytes), ArchiveConformanceError> {
    let key = new_key(scenario)?;
    let body: Bytes = (0..OBJECT_BYTES)
        .map(|index| u8::try_from(index % 251).unwrap_or_default())
        .collect();
    let put = store.put(&key, body.clone()).await;
    expect(scenario, &put, put.is_ok())?;
    Ok((key, body))
}

async fn remove(
    store: &impl ArchiveStore,
    scenario: &'static str,
    key: &ArchiveKey,
) -> Result<(), ArchiveConformanceError> {
    let deleted = store.delete(key).await;
    expect(scenario, &deleted, deleted.is_ok())
}

fn new_key(scenario: &'static str) -> Result<ArchiveKey, ArchiveConformanceError> {
    let key = ArchiveKey::new(&format!("conformance/{}/object.bin", Uuid::new_v4()));
    key.map_err(|error| ArchiveConformanceError {
        scenario,
        detail: error.to_string(),
    })
}

fn slice<'a>(body: &'a Bytes, range: &Range<u64>) -> Option<&'a [u8]> {
    let start = usize::try_from(range.start).ok()?;
    let end = usize::try_from(range.end).ok()?;
    body.get(start..end)
}

fn expect<T: Debug>(
    scenario: &'static str,
    result: &Result<T, ArchiveError>,
    held: bool,
) -> Result<(), ArchiveConformanceError> {
    if held {
        return Ok(());
    }
    let detail = match result {
        Ok(_) => "unexpected success".to_owned(),
        Err(error) => format!("unexpected answer: {error:?}"),
    };
    Err(ArchiveConformanceError { scenario, detail })
}
