#[cfg(feature = "archive-job")]
use jiff::SignedDuration;
use jiff::Timestamp;
use uuid::{Builder, Uuid};

use super::ActivityError;

const RANDOM_BYTES: usize = 10;

/// The time and the id of a new entry. The id holds whole milliseconds, so the time does too.
pub(super) fn stamp(at: Timestamp) -> Result<(Timestamp, Uuid), ActivityError> {
    const OUT_OF_RANGE: ActivityError = ActivityError::InvalidInput("activity before 1970");
    let millis = u64::try_from(at.as_millisecond()).map_err(|_| OUT_OF_RANGE)?;
    let occurred_at = Timestamp::from_millisecond(at.as_millisecond()).map_err(|_| OUT_OF_RANGE)?;
    let [_, _, _, _, _, _, random @ ..] = *Uuid::new_v4().as_bytes();
    let id = Builder::from_unix_timestamp_millis(millis, &random).into_uuid();
    Ok((occurred_at, id))
}

/// The time in an id that [`stamp`] made.
#[cfg(feature = "archive-job")]
pub(crate) fn time_of(id: Uuid) -> Timestamp {
    let [a, b, c, d, e, f, ..] = *id.as_bytes();
    let millis = i64::from_be_bytes([0, 0, a, b, c, d, e, f]);
    Timestamp::from_millisecond(millis).unwrap_or(Timestamp::MAX)
}

/// The smallest id an entry at `at` or later can have.
pub(crate) fn first_id_from(at: Timestamp) -> Uuid {
    let millis = at.as_millisecond();
    let below_a_millisecond =
        Timestamp::from_millisecond(millis).is_ok_and(|whole_millis| whole_millis < at);
    let millis = millis.saturating_add(i64::from(below_a_millisecond));
    let millis = u64::try_from(millis).unwrap_or(0);
    Builder::from_unix_timestamp_millis(millis, &[0; RANDOM_BYTES]).into_uuid()
}

/// The smallest id that every entry at `at` or earlier is below.
#[cfg(feature = "archive-job")]
pub(crate) fn first_id_after(at: Timestamp) -> Uuid {
    const MILLISECOND: SignedDuration = SignedDuration::from_millis(1);
    first_id_from(at.saturating_add(MILLISECOND).unwrap_or(Timestamp::MAX))
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::*;

    #[test]
    fn an_id_lies_between_the_bounds_of_its_millisecond() -> Result<(), Box<dyn std::error::Error>>
    {
        for micros in [
            0,
            1,
            999,
            1_000,
            1_800_000_000_000_001,
            1_800_000_000_000_999,
        ] {
            let at = Timestamp::from_microsecond(micros)?;
            let (occurred_at, id) = stamp(at)?;
            let next = occurred_at.checked_add(SignedDuration::from_millis(1))?;
            assert!(first_id_from(occurred_at) <= id, "{at}");
            assert!(id < first_id_from(next), "{at}");
            #[cfg(feature = "archive-job")]
            assert_eq!(time_of(id), occurred_at, "{at}");
        }
        Ok(())
    }

    #[test]
    fn a_bound_inside_a_millisecond_leaves_out_the_entries_before_it()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_, id) = stamp(Timestamp::from_microsecond(5_000)?)?;
        assert!(id < first_id_from(Timestamp::from_microsecond(5_001)?));
        assert!(id >= first_id_from(Timestamp::from_microsecond(4_001)?));
        Ok(())
    }

    #[test]
    fn a_time_before_1970_has_no_id() {
        assert!(matches!(
            stamp(Timestamp::MIN),
            Err(ActivityError::InvalidInput(_))
        ));
        assert_eq!(
            first_id_from(Timestamp::MIN),
            first_id_from(Timestamp::UNIX_EPOCH)
        );
    }
}
