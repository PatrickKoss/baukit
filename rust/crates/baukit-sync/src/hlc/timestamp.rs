use serde::{Deserialize, Serialize};

use super::{
    COUNTERS_PER_MILLISECOND, HlcError, HlcStep, MAX_ENCODED_TIMESTAMP, check_drift, check_physical,
};

/// A timestamp a client sent, before the server checked it.
///
/// Use it as the field type of a push request. The only way to the value is
/// [`Self::accept`], so a handler that forgets the drift check has no
/// [`HlcTimestamp`] to compare or store.
///
/// ```
/// use baukit_sync::hlc::{ClientTimestamp, DEFAULT_MAX_DRIFT_MS, HlcError, encode};
///
/// let server_now_ms = 1_700_000_000_000;
/// let in_a_year = encode(server_now_ms + 365 * DEFAULT_MAX_DRIFT_MS, 0)?;
/// assert_eq!(
///     ClientTimestamp::from(in_a_year).accept(server_now_ms, DEFAULT_MAX_DRIFT_MS),
///     Err(HlcError::RemoteTooFarAhead)
/// );
/// # Ok::<(), HlcError>(())
/// ```
///
/// It has no accessor and converts to nothing else:
///
/// ```compile_fail,E0277
/// let sent = baukit_sync::hlc::ClientTimestamp::from(1_001);
/// let stored: i64 = sent.into();
/// ```
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(transparent)]
pub struct ClientTimestamp(i64);

impl From<i64> for ClientTimestamp {
    fn from(sent: i64) -> Self {
        Self(sent)
    }
}

impl ClientTimestamp {
    /// Accepts the timestamp unless its wall time leads the server clock by
    /// more than `max_drift_ms`.
    ///
    /// # Errors
    ///
    /// [`HlcError::InvalidTimestamp`] and [`HlcError::RemoteTooFarAhead`] refuse
    /// the client's row. Answer them as a rejected outcome of that row with
    /// [`HlcError::code`]. [`HlcError::InvalidPhysicalClock`] for an invalid
    /// server time and [`HlcError::InvalidMaxDrift`] for a negative bound are
    /// faults of the server.
    pub fn accept(self, server_now_ms: i64, max_drift_ms: i64) -> Result<HlcTimestamp, HlcError> {
        let timestamp = HlcTimestamp::from_stored(self.0)?;
        check_physical(server_now_ms)?;
        check_drift(timestamp.parts().0, server_now_ms, max_drift_ms)?;
        Ok(timestamp)
    }
}

/// A valid timestamp that may be merged and stored.
///
/// It comes from a [`HybridLogicalClock`](super::HybridLogicalClock), from
/// [`ClientTimestamp::accept`] or from the server's own storage. The order is
/// the order of wall time and then counter. It does not implement
/// `Deserialize`, so a request type cannot hold one:
///
/// ```compile_fail,E0277
/// let sent: baukit_sync::hlc::HlcTimestamp = serde_json::from_str("1001")?;
/// # Ok::<(), serde_json::Error>(())
/// ```
///
/// With the `sqlx-postgres` feature it binds to and reads from a `BIGINT`
/// column. Reading a value outside `1..=MAX_ENCODED_TIMESTAMP` is an error.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct HlcTimestamp(i64);

impl HlcTimestamp {
    /// Restores a timestamp the server stored earlier. It checks the range and
    /// not the drift, so a value from a request goes through
    /// [`ClientTimestamp::accept`] instead.
    ///
    /// # Errors
    ///
    /// [`HlcError::InvalidTimestamp`] for a value outside
    /// `1..=MAX_ENCODED_TIMESTAMP`.
    pub fn from_stored(stored: i64) -> Result<Self, HlcError> {
        if (1..=MAX_ENCODED_TIMESTAMP).contains(&stored) {
            Ok(Self(stored))
        } else {
            Err(HlcError::InvalidTimestamp)
        }
    }

    /// The encoded value, for a column or a response.
    #[must_use]
    pub const fn get(self) -> i64 {
        self.0
    }

    /// Wall time in milliseconds and logical counter.
    #[must_use]
    pub const fn parts(self) -> HlcStep {
        let zero_based = self.0 - 1;
        (
            zero_based / COUNTERS_PER_MILLISECOND,
            zero_based % COUNTERS_PER_MILLISECOND,
        )
    }
}

#[cfg(feature = "sqlx-postgres")]
mod postgres {
    use sqlx::{
        Decode, Encode, Postgres, Type,
        encode::IsNull,
        error::BoxDynError,
        postgres::{PgArgumentBuffer, PgTypeInfo, PgValueRef},
    };

    use super::HlcTimestamp;

    impl Type<Postgres> for HlcTimestamp {
        fn type_info() -> PgTypeInfo {
            <i64 as Type<Postgres>>::type_info()
        }
    }

    impl Encode<'_, Postgres> for HlcTimestamp {
        fn encode_by_ref(&self, buffer: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
            <i64 as Encode<'_, Postgres>>::encode_by_ref(&self.0, buffer)
        }
    }

    impl<'r> Decode<'r, Postgres> for HlcTimestamp {
        fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
            let stored = <i64 as Decode<'r, Postgres>>::decode(value)?;
            Ok(Self::from_stored(stored)?)
        }
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::{ClientTimestamp, HlcTimestamp};
    use crate::hlc::{DEFAULT_MAX_DRIFT_MS, HlcError, encode};

    const SERVER_NOW_MS: i64 = 1_700_000_000_000;

    #[derive(Deserialize)]
    struct PushedRow {
        hlc: ClientTimestamp,
        edit: u8,
    }

    fn pushed(wall_time_ms: i64, edit: u8) -> PushedRow {
        let hlc = encode(wall_time_ms, 0).expect("encode");
        serde_json::from_value(serde_json::json!({ "hlc": hlc, "edit": edit })).expect("row")
    }

    fn push(stored: &mut Option<(HlcTimestamp, u8)>, row: &PushedRow) -> Result<(), HlcError> {
        let hlc = row.hlc.accept(SERVER_NOW_MS, DEFAULT_MAX_DRIFT_MS)?;
        if stored.is_none_or(|(winner, _)| hlc > winner) {
            *stored = Some((hlc, row.edit));
        }
        Ok(())
    }

    #[test]
    fn a_row_from_the_far_future_is_refused_and_later_edits_still_win() {
        let mut stored = None;
        push(&mut stored, &pushed(SERVER_NOW_MS, 1)).expect("first edit");

        let refused = push(
            &mut stored,
            &pushed(SERVER_NOW_MS + DEFAULT_MAX_DRIFT_MS + 1, 2),
        );
        assert_eq!(refused.map_err(HlcError::code), Err("remote_too_far_ahead"));

        push(&mut stored, &pushed(SERVER_NOW_MS + 1, 3)).expect("later edit");
        assert_eq!(stored.map(|(_, edit)| edit), Some(3));
    }

    #[test]
    fn accepts_up_to_the_drift_bound() {
        let sent = ClientTimestamp::from(encode(2_000, 0).expect("encode"));
        assert_eq!(
            sent.accept(1_000, 1_000).map(HlcTimestamp::parts),
            Ok((2_000, 0))
        );
        assert_eq!(sent.accept(999, 1_000), Err(HlcError::RemoteTooFarAhead));
    }

    #[test]
    fn tells_a_malformed_timestamp_from_a_server_fault() {
        let malformed = ClientTimestamp::from(0);
        assert_eq!(
            malformed.accept(1_000, 1_000),
            Err(HlcError::InvalidTimestamp)
        );
        let sent = ClientTimestamp::from(1);
        assert_eq!(sent.accept(-1, 1_000), Err(HlcError::InvalidPhysicalClock));
        assert_eq!(sent.accept(1_000, -1), Err(HlcError::InvalidMaxDrift));
    }
}
