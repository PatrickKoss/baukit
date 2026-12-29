use proptest::prelude::*;

use super::*;

const SEGMENT: Uuid = Uuid::from_u128(7);

fn code(value: &str) -> Code {
    Code::new(value).expect("code")
}

fn actor() -> impl Strategy<Value = ArchivedActor> {
    prop_oneof![
        Just(ArchivedActor::Owner),
        any::<u128>().prop_map(|feed| ArchivedActor::Member(Uuid::from_u128(feed))),
        Just(ArchivedActor::Support),
        Just(ArchivedActor::System),
    ]
}

fn entry() -> impl Strategy<Value = ArchivedActivity> {
    (
        any::<u128>(),
        0_i64..4_000_000_000_000,
        actor(),
        prop::option::of(any::<u128>()),
        1_u64..=u64::MAX,
        prop::option::of((any::<bool>(), any::<u128>())),
    )
        .prop_map(
            |(id, millis, actor, target, count, decision)| ArchivedActivity {
                id: Uuid::from_u128(id),
                occurred_at: Timestamp::from_millisecond(millis).expect("time"),
                action: code("note.updated"),
                outcome: Outcome::Succeeded,
                actor,
                via: target.map_or(Via::Session, |id| Via::ApiToken(Uuid::from_u128(id))),
                target_kind: target.map(|_| code("note")),
                target_id: target.map(Uuid::from_u128),
                count: NonZeroU64::new(count).expect("count"),
                decision: decision.map(|(approved, action)| {
                    let action = Uuid::from_u128(action);
                    if approved {
                        ActivityDecision::Approved(action)
                    } else {
                        ActivityDecision::Rejected(action)
                    }
                }),
            },
        )
}

fn feeds() -> impl Strategy<Value = Vec<Vec<ArchivedActivity>>> {
    prop::collection::vec(prop::collection::vec(entry(), 1..6), 1..5)
}

struct Built {
    keys: Vec<RecordKey>,
    object: SegmentObject,
    blocks: Vec<ActivityBlock>,
}

fn build(feeds: &[Vec<ArchivedActivity>]) -> Built {
    let mut segment = ActivitySegment::new(SEGMENT);
    let mut keys = Vec::new();
    for (feed, entries) in (1..).map(Uuid::from_u128).zip(feeds) {
        let key = RecordKey::generate().expect("key");
        segment.add_feed(feed, &key, entries).expect("block");
        keys.push(key);
    }
    let (object, blocks) = segment.finish().expect("object");
    Built {
        keys,
        object,
        blocks,
    }
}

fn cut(object: &SegmentObject, block: &ActivityBlock) -> Vec<u8> {
    let start = usize::try_from(block.range.start).expect("start");
    let end = usize::try_from(block.range.end).expect("end");
    object.body[start..end].to_vec()
}

proptest! {
    #[test]
    fn each_feed_reads_back_its_own_entries(feeds in feeds()) {
        let built = build(&feeds);
        for ((entries, key), block) in feeds.iter().zip(&built.keys).zip(&built.blocks) {
            let bytes = cut(&built.object, block);
            let read = open_activity_block(SEGMENT, block.feed, key, &bytes).expect("open");
            prop_assert_eq!(&read, entries);
        }
        prop_assert_eq!(built.object.digest, crate::ArchiveDigest::of(&built.object.body));
    }

    #[test]
    fn a_changed_or_shortened_block_does_not_open(
        feeds in feeds(),
        place in any::<prop::sample::Index>(),
        flip in 1_u8..=255,
    ) {
        let built = build(&feeds);
        let (key, block) = (&built.keys[0], &built.blocks[0]);
        let bytes = cut(&built.object, block);
        let place = place.index(bytes.len());
        prop_assert!(open_activity_block(SEGMENT, block.feed, key, &bytes[..place]).is_err());
        let mut changed = bytes;
        changed[place] ^= flip;
        prop_assert!(open_activity_block(SEGMENT, block.feed, key, &changed).is_err());
    }
}

fn one_entry() -> ArchivedActivity {
    ArchivedActivity {
        id: Uuid::from_u128(1),
        occurred_at: Timestamp::UNIX_EPOCH,
        action: code("note.updated"),
        outcome: Outcome::Succeeded,
        actor: ArchivedActor::Owner,
        via: Via::Session,
        target_kind: None,
        target_id: None,
        count: NonZeroU64::MIN,
        decision: None,
    }
}

#[test]
fn a_block_opens_only_with_its_key_for_its_feed_and_segment() {
    let built = build(&[vec![one_entry()], vec![one_entry()]]);
    let (key, other_key) = (&built.keys[0], &built.keys[1]);
    let (block, other_block) = (&built.blocks[0], &built.blocks[1]);
    let bytes = cut(&built.object, block);
    let refused = |segment, feed, key| {
        matches!(
            open_activity_block(segment, feed, key, &bytes),
            Err(SegmentError::Seal(_))
        )
    };
    assert!(refused(SEGMENT, block.feed, other_key));
    assert!(refused(SEGMENT, other_block.feed, key));
    assert!(refused(Uuid::from_u128(8), block.feed, key));
    assert!(open_activity_block(SEGMENT, block.feed, key, &bytes).is_ok());
}

#[test]
fn the_object_starts_with_its_format_and_shows_no_entry() {
    let built = build(&[vec![one_entry()]]);
    assert!(
        built
            .object
            .body
            .starts_with(b"baukit-activity-blocks/v1\n")
    );
    let shown = String::from_utf8_lossy(&built.object.body).into_owned();
    assert!(!shown.contains("note.updated"));
    assert_eq!(
        built.object.key.as_str(),
        "activity/00000000-0000-0000-0000-000000000007/blocks"
    );
}

#[test]
fn a_feed_has_one_block_and_a_block_has_an_entry() {
    let key = RecordKey::generate().expect("key");
    let mut segment = ActivitySegment::new(SEGMENT);
    assert!(segment.add_feed(Uuid::nil(), &key, &[]).is_err());
    assert!(segment.clone().finish().is_err());
    segment
        .add_feed(Uuid::nil(), &key, &[one_entry()])
        .expect("block");
    assert!(segment.add_feed(Uuid::nil(), &key, &[one_entry()]).is_err());
}
