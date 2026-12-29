use baukit_credential_vault::RecordKey;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    ArchivedActivity, SegmentError,
    activity_segment::{lines_of, open_lines, seal_lines},
    lines::{push_line, read_first, read_line},
};
use crate::retention::count;

const PART_FORMAT: &str = "baukit-activity-request-part/v1";

/// The place of a part, sealed with its entries so that no part can stand in for another one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PartPlace {
    pub(super) feed: Uuid,
    pub(super) request: Uuid,
    pub(super) result: Uuid,
    pub(super) number: u32,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PartStart {
    format: String,
    result: Uuid,
    number: u32,
    entries: u64,
}

pub(super) fn seal_part(
    place: PartPlace,
    key: &RecordKey,
    entries: &[ArchivedActivity],
) -> Result<Vec<u8>, SegmentError> {
    let mut plain = Vec::new();
    push_line(
        &mut plain,
        &PartStart {
            format: PART_FORMAT.to_owned(),
            result: place.result,
            number: place.number,
            entries: count(entries.len()),
        },
    )?;
    for entry in entries {
        push_line(&mut plain, entry)?;
    }
    seal_lines(place.feed, place.request, key, plain)
}

pub(super) fn open_part(
    place: PartPlace,
    key: &RecordKey,
    sealed: &[u8],
) -> Result<Vec<ArchivedActivity>, SegmentError> {
    let opened = open_lines(place.feed, place.request, key, sealed)?;
    let (start, lines) = read_first::<PartStart>(lines_of(&opened), PART_FORMAT)?;
    if (start.result, start.number) != (place.result, place.number) {
        return Err(SegmentError::Malformed("a part has another place"));
    }
    let entries = lines.map(read_line).collect::<Result<Vec<_>, _>>()?;
    if count(entries.len()) != start.entries {
        return Err(SegmentError::Malformed("a part holds another count"));
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use super::*;

    const PLACE: PartPlace = PartPlace {
        feed: Uuid::from_u128(1),
        request: Uuid::from_u128(2),
        result: Uuid::from_u128(3),
        number: 4,
    };

    #[test]
    fn a_part_opens_only_at_its_own_place_and_with_its_own_key() -> Result<(), Box<dyn Error>> {
        let key = RecordKey::generate()?;
        let sealed = seal_part(PLACE, &key, &[])?;
        assert_eq!(open_part(PLACE, &key, &sealed)?, []);

        let other = Uuid::from_u128(9);
        for place in [
            PartPlace {
                feed: other,
                ..PLACE
            },
            PartPlace {
                request: other,
                ..PLACE
            },
            PartPlace {
                result: other,
                ..PLACE
            },
            PartPlace { number: 5, ..PLACE },
        ] {
            assert!(open_part(place, &key, &sealed).is_err(), "{place:?}");
        }
        assert!(open_part(PLACE, &RecordKey::generate()?, &sealed).is_err());
        Ok(())
    }
}
