use std::ops::Range;

use baukit_audit::{
    ArchiveDigest, ArchiveError, ArchiveKey, ArchivePart, ArchiveStore, MemoryArchiveStore,
    check_archive_store_conformance,
};
use bytes::Bytes;

const BODY: &[u8] = b"archived entries";

fn key(value: &str) -> ArchiveKey {
    ArchiveKey::new(value).expect("valid key")
}

async fn store_with_body() -> (MemoryArchiveStore, ArchiveKey) {
    let store = MemoryArchiveStore::new();
    let key = key("chain/one");
    store
        .put(&key, Bytes::from_static(BODY))
        .await
        .expect("put");
    (store, key)
}

#[tokio::test]
async fn the_memory_store_keeps_the_contract() {
    let store = MemoryArchiveStore::new();
    check_archive_store_conformance(&store)
        .await
        .expect("contract");
    assert_eq!(store.keys(), []);
}

#[tokio::test]
async fn an_unreachable_store_never_reports_an_absent_object() {
    let (store, key) = store_with_body().await;
    store.set_reachable(false);
    let read = store.read_range(&key, 0..1).await;
    assert!(matches!(read, Err(ArchiveError::Unavailable(_))));
    let deleted = store.delete(&key).await;
    assert!(matches!(deleted, Err(ArchiveError::Unavailable(_))));
    store.set_reachable(true);
    assert_eq!(store.keys(), [key]);
}

#[tokio::test]
async fn a_put_with_an_unknown_outcome_can_land_after_a_delete() {
    let store = MemoryArchiveStore::new();
    let key = key("chain/one");
    store.delay_next_put();
    let put = store.put(&key, Bytes::from_static(BODY)).await;
    assert!(matches!(put, Err(ArchiveError::Unavailable(_))));
    store.delete(&key).await.expect("nothing there yet");
    assert_eq!(store.keys(), []);

    store.land_delayed_puts();
    let read = store.read_verified(&key, &ArchiveDigest::of(BODY)).await;
    assert_eq!(read.expect("landed"), BODY);
}

#[tokio::test]
async fn a_late_put_keeps_the_object_of_a_second_attempt() {
    let store = MemoryArchiveStore::new();
    let key = key("chain/one");
    store.delay_next_put();
    let first = store.put(&key, Bytes::from_static(b"first")).await;
    assert!(matches!(first, Err(ArchiveError::Unavailable(_))));
    let second = store.put(&key, Bytes::from_static(BODY)).await;
    second.expect("the key is still free");

    store.land_delayed_puts();
    let read = store.read_verified(&key, &ArchiveDigest::of(BODY)).await;
    assert_eq!(read.expect("second attempt"), BODY);
}

#[tokio::test]
async fn a_damaged_object_fails_the_verified_read() {
    let (store, key) = store_with_body().await;
    let digest = ArchiveDigest::of(BODY);
    for damaged in [
        &BODY[..4],
        b"archived entrieX",
        b"archived entries and more",
    ] {
        store.overwrite(&key, Bytes::copy_from_slice(damaged));
        let read = store.read_verified(&key, &digest).await;
        assert!(matches!(read, Err(ArchiveError::DigestMismatch)));
    }
}

/// Reports the right object length and drops the last byte of every read.
struct ShortReads;

impl ArchiveStore for ShortReads {
    async fn put(&self, _key: &ArchiveKey, _body: Bytes) -> Result<(), ArchiveError> {
        Ok(())
    }

    async fn read_range(
        &self,
        _key: &ArchiveKey,
        range: Range<u64>,
    ) -> Result<ArchivePart, ArchiveError> {
        ArchivePart::new(&range, 16, Bytes::from_static(&BODY[..15]))
    }

    async fn delete(&self, _key: &ArchiveKey) -> Result<(), ArchiveError> {
        Ok(())
    }
}

#[tokio::test]
async fn an_adapter_with_short_reads_fails() {
    let read = ShortReads
        .read_verified(&key("chain/one"), &ArchiveDigest::of(BODY))
        .await;
    assert!(matches!(
        read,
        Err(ArchiveError::Incomplete {
            expected: 16,
            received: 15
        })
    ));
    let violation = check_archive_store_conformance(&ShortReads).await;
    assert_eq!(violation.expect_err("violation").scenario, "read back");
}

#[test]
fn keys_accept_only_plain_segments() {
    let longest = "k".repeat(512);
    for valid in ["a", "chain/0198-c1/payload_security.v1", longest.as_str()] {
        assert_eq!(key(valid).as_str(), valid);
    }
    let too_long = "k".repeat(513);
    for invalid in [
        "", "/a", "a/", "a//b", "a/../b", ".a", "a b", "a#b", "a%2Fb", "ä", &too_long,
    ] {
        assert!(
            matches!(ArchiveKey::new(invalid), Err(ArchiveError::InvalidInput(_))),
            "{invalid:?}"
        );
    }
}
