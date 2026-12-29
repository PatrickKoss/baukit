use std::time::Duration;

use baukit_core::clock::SystemClock;
use bytes::Bytes;
use uuid::Uuid;

use super::*;
use crate::{
    MemoryArchiveStore,
    archive_job::{SegmentKind, SegmentPart},
};

fn objects() -> Vec<SegmentObject> {
    [SegmentPart::Headers, SegmentPart::Blocks]
        .map(|part| {
            let body = part.as_str().as_bytes().to_vec();
            SegmentObject::new(SegmentKind::Activity, Uuid::from_u128(1), part, body)
                .expect("object")
        })
        .to_vec()
}

fn in_a_minute() -> Instant {
    Instant::now() + Duration::from_secs(60)
}

#[tokio::test]
async fn two_stores_get_every_object() {
    let (first, second) = (MemoryArchiveStore::new(), MemoryArchiveStore::new());
    let stores = ArchiveStores::Two {
        first: first.clone(),
        second: second.clone(),
    };
    stores
        .write(&objects(), &SystemClock, in_a_minute())
        .await
        .expect("written");
    assert_eq!(first.keys().len(), 2);
    assert_eq!(first.keys(), second.keys());
}

#[tokio::test]
async fn one_store_configured_twice_is_refused() {
    let store = MemoryArchiveStore::new();
    let stores = ArchiveStores::Two {
        first: store.clone(),
        second: store,
    };
    let refused = stores.write(&objects(), &SystemClock, in_a_minute()).await;
    assert!(matches!(refused, Err(AuditArchiveError::SameStore)));
}

#[tokio::test]
async fn a_second_store_that_does_not_answer_is_not_a_second_copy() {
    let second = MemoryArchiveStore::new();
    second.set_reachable(false);
    let stores = ArchiveStores::Two {
        first: MemoryArchiveStore::new(),
        second,
    };
    let failed = stores.write(&objects(), &SystemClock, in_a_minute()).await;
    assert!(matches!(
        failed,
        Err(AuditArchiveError::Archive(ArchiveError::Unavailable(_)))
    ));
}

#[tokio::test]
async fn a_taken_name_counts_only_with_the_same_bytes() {
    let objects = objects();
    let store = MemoryArchiveStore::new();
    let stores = ArchiveStores::One(store.clone());
    store.overwrite(&objects[1].key, objects[1].body.clone());
    stores
        .write(&objects, &SystemClock, in_a_minute())
        .await
        .expect("the same bytes");

    store.overwrite(&objects[1].key, Bytes::from_static(b"other bytes"));
    assert!(
        stores
            .write(&objects, &SystemClock, in_a_minute())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn nothing_is_sent_after_the_deadline() {
    let store = MemoryArchiveStore::new();
    let stores = ArchiveStores::One(store.clone());
    let late = stores.write(&objects(), &SystemClock, Instant::now()).await;
    assert!(matches!(late, Err(AuditArchiveError::Overdue)));
    assert_eq!(store.keys(), []);
}
