use std::time::Duration;

use baukit_core::clock::SystemClock;
use bytes::Bytes;
use uuid::Uuid;

use super::*;
use crate::{
    MemoryArchiveStore,
    archive_job::{
        SegmentKind, SegmentPart,
        fixture::{named, one, two},
    },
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
    let stores = two(&first, &second);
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
    let stores = two(&store, &store);
    let refused = stores.write(&objects(), &SystemClock, in_a_minute()).await;
    assert!(matches!(refused, Err(AuditArchiveError::SameStore)));
}

#[test]
fn two_stores_need_two_ids() {
    let store = MemoryArchiveStore::new();
    let same = ArchiveStores::Two {
        first: named("first", store.clone()),
        second: named("first", store.clone()),
    };
    assert!(matches!(
        same.require_two_ids(),
        Err(AuditArchiveError::SameStore)
    ));
    assert!(two(&store, &store).require_two_ids().is_ok());
}

#[tokio::test]
async fn a_delete_or_a_read_goes_only_to_the_stores_that_have_a_copy() {
    let (first, second) = (MemoryArchiveStore::new(), MemoryArchiveStore::new());
    let objects = objects();
    let segment = Uuid::from_u128(1);
    let blocks = SegmentPart::Blocks;
    for store in [&first, &second] {
        one(store)
            .write(&objects, &SystemClock, in_a_minute())
            .await
            .expect("written");
    }
    let stores = two(&first, &second);

    let only_second = ["second".to_owned()];
    stores
        .delete(SegmentKind::Activity, segment, blocks, &only_second)
        .await
        .expect("deleted");
    assert_eq!((first.keys().len(), second.keys().len()), (2, 1));

    let unknown = ["third".to_owned()];
    let refused = stores
        .delete(SegmentKind::Activity, segment, blocks, &unknown)
        .await;
    assert!(matches!(refused, Err(AuditArchiveError::UnknownStore)));
    let unread = stores.read_block(segment, 0..1, &unknown).await;
    assert!(matches!(unread, Err(AuditArchiveError::UnknownStore)));
    assert!(!stores.reach(&unknown));
}

#[tokio::test]
async fn a_second_store_that_does_not_answer_is_not_a_second_copy() {
    let second = MemoryArchiveStore::new();
    second.set_reachable(false);
    let stores = two(&MemoryArchiveStore::new(), &second);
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
    let stores = one(&store);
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
    let stores = one(&store);
    let late = stores.write(&objects(), &SystemClock, Instant::now()).await;
    assert!(matches!(late, Err(AuditArchiveError::Overdue)));
    assert_eq!(store.keys(), []);
}
