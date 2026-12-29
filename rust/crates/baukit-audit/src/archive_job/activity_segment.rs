use std::{num::NonZeroU64, ops::Range};

use baukit_credential_vault::{
    CredentialSecrets, EncryptedField, NONCE_LENGTH, RecordKey, SealedCredentials,
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    SegmentError, SegmentKind, SegmentObject, SegmentPart,
    lines::{push_line, read_first, read_line},
};
use crate::{ActivityDecision, Code, Outcome, Via};

const BLOCKS_FORMAT: &[u8] = b"baukit-activity-blocks/v1\n";
const BLOCK_FORMAT: &str = "baukit-activity-block/v1";
const BLOCK_FIELD: &str = "block";
const RECORD_ID_LENGTH: usize = 16;

/// Who acted, as the row of the feed names them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "feed", rename_all = "snake_case")]
pub enum ArchivedActor {
    Owner,
    /// The feed of the member and not the account id, so the erasure of the member also reaches the
    /// archived entries.
    Member(Uuid),
    Support,
    System,
}

/// One entry of an activity feed in the archive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchivedActivity {
    pub id: Uuid,
    pub occurred_at: Timestamp,
    pub action: Code,
    pub outcome: Outcome,
    pub actor: ArchivedActor,
    pub via: Via,
    pub target_kind: Option<Code>,
    pub target_id: Option<Uuid>,
    pub count: NonZeroU64,
    pub decision: Option<ActivityDecision>,
}

/// Where the sealed entries of one feed lie in the object of a segment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityBlock {
    pub feed: Uuid,
    pub range: Range<u64>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BlockStart {
    format: String,
    entries: u64,
}

/// Builds the object that holds the entries of many feeds, each feed sealed with its own key.
#[derive(Clone, Debug)]
pub struct ActivitySegment {
    id: Uuid,
    body: Vec<u8>,
    blocks: Vec<ActivityBlock>,
}

impl ActivitySegment {
    #[must_use]
    pub fn new(id: Uuid) -> Self {
        Self {
            id,
            body: BLOCKS_FORMAT.to_vec(),
            blocks: Vec::new(),
        }
    }

    /// Seals the entries of `feed` with `key`. The block opens only for this feed and this segment.
    ///
    /// # Errors
    ///
    /// [`SegmentError::Malformed`] without an entry or for a feed that already has a block, and
    /// [`SegmentError::Seal`] when the key cannot seal.
    pub fn add_feed(
        &mut self,
        feed: Uuid,
        key: &RecordKey,
        entries: &[ArchivedActivity],
    ) -> Result<(), SegmentError> {
        if entries.is_empty() {
            return Err(SegmentError::Malformed("a block has at least one entry"));
        }
        if self.blocks.iter().any(|block| block.feed == feed) {
            return Err(SegmentError::Malformed("a feed has one block in a segment"));
        }
        let start = crate::retention::count(self.body.len());
        self.body.extend(seal(self.id, feed, key, entries)?);
        let end = crate::retention::count(self.body.len());
        self.blocks.push(ActivityBlock {
            feed,
            range: start..end,
        });
        Ok(())
    }

    /// The object and the place of each block in it.
    ///
    /// # Errors
    ///
    /// [`SegmentError::Malformed`] when no feed was added.
    pub fn finish(self) -> Result<(SegmentObject, Vec<ActivityBlock>), SegmentError> {
        if self.blocks.is_empty() {
            return Err(SegmentError::Malformed("a segment has at least one block"));
        }
        let object = SegmentObject::new(
            SegmentKind::Activity,
            self.id,
            SegmentPart::Blocks,
            self.body,
        )?;
        Ok((object, self.blocks))
    }
}

fn seal(
    segment: Uuid,
    feed: Uuid,
    key: &RecordKey,
    entries: &[ArchivedActivity],
) -> Result<Vec<u8>, SegmentError> {
    let mut plain = Vec::new();
    push_line(
        &mut plain,
        &BlockStart {
            format: BLOCK_FORMAT.to_owned(),
            entries: crate::retention::count(entries.len()),
        },
    )?;
    for entry in entries {
        push_line(&mut plain, entry)?;
    }
    seal_lines(feed, segment, key, plain)
}

/// Seals `plain` so that it opens only for this feed and this scope.
pub(super) fn seal_lines(
    feed: Uuid,
    scope: Uuid,
    key: &RecordKey,
    plain: Vec<u8>,
) -> Result<Vec<u8>, SegmentError> {
    let secrets = CredentialSecrets::new().with(BLOCK_FIELD, plain)?;
    let mut sealed = key.cipher()?.seal_record_for(feed, scope, &secrets)?;
    let field = sealed
        .fields
        .remove(BLOCK_FIELD)
        .ok_or(SegmentError::Malformed("a sealed block has one field"))?;
    Ok([
        sealed.record_id.as_bytes().as_slice(),
        &field.nonce,
        &field.ciphertext,
    ]
    .concat())
}

/// Opens what [`seal_lines`] made for the same feed and scope.
pub(super) fn open_lines(
    feed: Uuid,
    scope: Uuid,
    key: &RecordKey,
    block: &[u8],
) -> Result<CredentialSecrets, SegmentError> {
    const TOO_SHORT: SegmentError = SegmentError::Malformed("a block is too short");
    let (record_id, sealed) = block
        .split_first_chunk::<RECORD_ID_LENGTH>()
        .ok_or(TOO_SHORT)?;
    let (nonce, ciphertext) = sealed
        .split_first_chunk::<NONCE_LENGTH>()
        .ok_or(TOO_SHORT)?;
    let field = EncryptedField {
        ciphertext: ciphertext.to_vec(),
        nonce: nonce.to_vec(),
    };
    Ok(key.cipher()?.open_record_for(
        feed,
        &SealedCredentials {
            scope_id: scope,
            record_id: Uuid::from_bytes(*record_id),
            fields: [(BLOCK_FIELD.to_owned(), field)].into(),
            key_version: RecordKey::VERSION,
        },
    )?)
}

/// The lines in what [`open_lines`] opened.
pub(super) fn lines_of(opened: &CredentialSecrets) -> &[u8] {
    opened.get(BLOCK_FIELD).unwrap_or_default()
}

/// Opens the block that [`ActivityBlock::range`] cuts out of the object of `segment`.
///
/// # Errors
///
/// [`SegmentError::Seal`] with another key, feed or segment and for changed bytes, and
/// [`SegmentError::Malformed`] when `block` is too short or its content is unknown.
pub fn open_activity_block(
    segment: Uuid,
    feed: Uuid,
    key: &RecordKey,
    block: &[u8],
) -> Result<Vec<ArchivedActivity>, SegmentError> {
    let opened = open_lines(feed, segment, key, block)?;
    let (start, lines) = read_first::<BlockStart>(lines_of(&opened), BLOCK_FORMAT)?;
    let entries = lines.map(read_line).collect::<Result<Vec<_>, _>>()?;
    if crate::retention::count(entries.len()) != start.entries {
        return Err(SegmentError::Malformed("a block holds another count"));
    }
    Ok(entries)
}

#[cfg(test)]
#[path = "activity_segment_tests.rs"]
mod tests;
