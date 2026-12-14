//! Pull-cursor rules for tombstone purge horizons.
//!
//! A server that purges tombstones keeps one horizon per owner: the greatest
//! revision of any tombstone it purged. A pull cursor below that horizon can
//! no longer replay every deletion, so the client must rebuild from cursor
//! zero. The constants here are the stable wire signal that
//! `@baukit/sync-client` already decodes: HTTP 409 with error code
//! `resync_required` and the horizon in `details.horizonRevision`.
//!
//! A rebuild from cursor zero is a resync pass. Its pages stop at rows whose
//! revisions are below the horizon, so the rule above would answer the pass's
//! second page with `resync_required` again. A pass therefore carries the
//! horizon it started at: a page whose next cursor is still below the horizon
//! returns it as `horizonRevision`, the client sends it back with that cursor,
//! and [`check_pass_position`] accepts the cursor while the owner's horizon still
//! equals it. A purge that raised the horizon during the pass may have removed
//! a tombstone the pass had not reached, so the pass restarts from zero.
//!
//! One revision can stamp several rows, so a `(revision, id)` cursor can stand
//! inside a revision with more rows to come. At the horizon's own revision such
//! a cursor is still below the horizon: the purge may have removed a tombstone
//! with a higher id. [`CursorPosition`] tells the two cases apart.

use thiserror::Error;

/// HTTP status of a stale-cursor response.
pub const RESYNC_REQUIRED_STATUS: u16 = 409;

/// Stable error `code` of a stale-cursor response.
pub const RESYNC_REQUIRED_CODE: &str = "resync_required";

/// Error `details` key that carries the owner's purge horizon.
pub const HORIZON_REVISION_DETAIL: &str = "horizonRevision";

/// Pull request and page field that carries a resync pass's horizon.
pub const PASS_HORIZON_FIELD: &str = "horizonRevision";

/// Cursor that requests a full rebuild. It is valid at every horizon.
pub const FULL_RESYNC_CURSOR: i64 = 0;

/// Where a pull cursor stands in the revision order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CursorPosition {
    /// Past every row stamped at or below this revision, as a revision-only
    /// cursor is.
    AfterRevision(i64),
    /// After some row of this revision, with higher ids of it possibly to come.
    WithinRevision(i64),
}

impl CursorPosition {
    /// The cursor's revision.
    #[must_use]
    pub const fn revision(self) -> i64 {
        match self {
            Self::AfterRevision(revision) | Self::WithinRevision(revision) => revision,
        }
    }

    const fn is_below(self, horizon_revision: i64) -> bool {
        match self {
            Self::AfterRevision(revision) => revision < horizon_revision,
            Self::WithinRevision(revision) => revision <= horizon_revision,
        }
    }
}

/// Reason a pull cursor cannot be served incrementally.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[non_exhaustive]
pub enum PullCursorError {
    /// The cursor is below zero, which no revision counter can produce.
    #[error("pull cursor must not be negative")]
    Negative,
    /// The cursor is above zero and below the owner's purge horizon.
    #[error("pull cursor is below the purge horizon {horizon_revision}")]
    ResyncRequired {
        /// The owner's current purge horizon.
        horizon_revision: i64,
    },
}

/// Checks a revision-only pull cursor against the owner's purge horizon.
///
/// For a `(revision, id)` cursor use [`check_pass_position`].
///
/// Cursor zero is always accepted. A cursor equal to or above the horizon is a
/// valid incremental request. A cursor between zero and the horizon returns
/// [`PullCursorError::ResyncRequired`]. Pass zero as the horizon for an owner
/// that has none.
///
/// ```
/// use baukit_sync::horizon::{PullCursorError, check_pull_cursor};
///
/// assert_eq!(check_pull_cursor(0, 42), Ok(()));
/// assert_eq!(check_pull_cursor(42, 42), Ok(()));
/// assert_eq!(
///     check_pull_cursor(41, 42),
///     Err(PullCursorError::ResyncRequired { horizon_revision: 42 })
/// );
/// ```
///
/// # Errors
///
/// Returns [`PullCursorError::Negative`] for a negative cursor and
/// [`PullCursorError::ResyncRequired`] for a stale one.
pub const fn check_pull_cursor(cursor: i64, horizon_revision: i64) -> Result<(), PullCursorError> {
    check_pass_cursor(cursor, horizon_revision, None)
}

/// Checks a revision-only pull cursor that may belong to a resync pass.
///
/// For a `(revision, id)` cursor use [`check_pass_position`]: its revision
/// alone does not say whether rows of that revision are still to come.
///
/// `pass_horizon` is the `horizonRevision` the previous page of the pass
/// returned, or `None` outside a pass. A cursor below the horizon is accepted
/// when `pass_horizon` equals the owner's current horizon. Every other cursor
/// follows [`check_pull_cursor`]. Only a value from a pull page starts a pass:
/// a client that copies the horizon of a `resync_required` answer keeps its
/// stale rows.
///
/// ```
/// use baukit_sync::horizon::{PullCursorError, check_pass_cursor};
///
/// assert_eq!(check_pass_cursor(5, 42, Some(42)), Ok(()));
/// assert_eq!(
///     check_pass_cursor(5, 43, Some(42)),
///     Err(PullCursorError::ResyncRequired { horizon_revision: 43 })
/// );
/// ```
///
/// # Errors
///
/// Returns [`PullCursorError::Negative`] for a negative cursor and
/// [`PullCursorError::ResyncRequired`] for a stale one.
pub const fn check_pass_cursor(
    cursor: i64,
    horizon_revision: i64,
    pass_horizon: Option<i64>,
) -> Result<(), PullCursorError> {
    check_pass_position(
        CursorPosition::AfterRevision(cursor),
        horizon_revision,
        pass_horizon,
    )
}

/// Checks the position of a pull cursor that may belong to a resync pass.
///
/// Like [`check_pass_cursor`], but a cursor inside the horizon's revision is
/// below the horizon.
///
/// ```
/// use baukit_sync::horizon::{CursorPosition, PullCursorError, check_pass_position};
///
/// assert_eq!(check_pass_position(CursorPosition::AfterRevision(42), 42, None), Ok(()));
/// assert_eq!(
///     check_pass_position(CursorPosition::WithinRevision(42), 42, None),
///     Err(PullCursorError::ResyncRequired { horizon_revision: 42 })
/// );
/// assert_eq!(check_pass_position(CursorPosition::WithinRevision(42), 42, Some(42)), Ok(()));
/// ```
///
/// # Errors
///
/// Returns [`PullCursorError::Negative`] for a negative cursor and
/// [`PullCursorError::ResyncRequired`] for a stale one.
pub const fn check_pass_position(
    cursor: CursorPosition,
    horizon_revision: i64,
    pass_horizon: Option<i64>,
) -> Result<(), PullCursorError> {
    if cursor.revision() < FULL_RESYNC_CURSOR {
        return Err(PullCursorError::Negative);
    }
    if let Some(pass) = pass_horizon
        && pass == horizon_revision
    {
        return Ok(());
    }
    if cursor.revision() > FULL_RESYNC_CURSOR && cursor.is_below(horizon_revision) {
        return Err(PullCursorError::ResyncRequired { horizon_revision });
    }
    Ok(())
}

/// The `horizonRevision` a pull page returns for its revision-only next cursor.
///
/// It is the horizon while `next_revision` is still below it, and `None` once
/// the cursor reached it and the pass is over.
#[must_use]
pub const fn page_pass_horizon(next_revision: i64, horizon_revision: i64) -> Option<i64> {
    page_pass_horizon_at(
        CursorPosition::AfterRevision(next_revision),
        horizon_revision,
    )
}

/// The `horizonRevision` a pull page returns for the position of its next cursor.
///
/// Like [`page_pass_horizon`], but the pass goes on while the cursor is inside
/// the horizon's revision.
#[must_use]
pub const fn page_pass_horizon_at(next: CursorPosition, horizon_revision: i64) -> Option<i64> {
    if next.is_below(horizon_revision) {
        Some(horizon_revision)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::*;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Fixture {
        cursors: Vec<CursorVector>,
        pages: Vec<PageVector>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct CursorVector {
        name: String,
        cursor: i64,
        #[serde(default)]
        within_revision: bool,
        horizon_revision: i64,
        pass_horizon_revision: Option<i64>,
        verdict: String,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct PageVector {
        name: String,
        next_revision: i64,
        #[serde(default)]
        within_revision: bool,
        horizon_revision: i64,
        pass_horizon_revision: Option<i64>,
    }

    const fn position(revision: i64, within_revision: bool) -> CursorPosition {
        if within_revision {
            CursorPosition::WithinRevision(revision)
        } else {
            CursorPosition::AfterRevision(revision)
        }
    }

    fn verdict(result: Result<(), PullCursorError>) -> &'static str {
        match result {
            Ok(()) => "accept",
            Err(PullCursorError::Negative) => "negative",
            Err(PullCursorError::ResyncRequired { .. }) => RESYNC_REQUIRED_CODE,
        }
    }

    fn fixture() -> Fixture {
        serde_json::from_str(include_str!("../../../../fixtures/sync/pull-pass-v1.json"))
            .expect("shared pull-pass vectors must be valid JSON")
    }

    #[test]
    fn cursor_vectors_match_the_shared_fixture() {
        for vector in fixture().cursors {
            let result = check_pass_position(
                position(vector.cursor, vector.within_revision),
                vector.horizon_revision,
                vector.pass_horizon_revision,
            );
            assert_eq!(verdict(result), vector.verdict, "{}", vector.name);
        }
    }

    #[test]
    fn page_vectors_match_the_shared_fixture() {
        for vector in fixture().pages {
            assert_eq!(
                page_pass_horizon_at(
                    position(vector.next_revision, vector.within_revision),
                    vector.horizon_revision
                ),
                vector.pass_horizon_revision,
                "{}",
                vector.name
            );
        }
    }

    #[test]
    fn cursor_zero_is_accepted_at_every_horizon() {
        assert_eq!(check_pull_cursor(0, 0), Ok(()));
        assert_eq!(check_pull_cursor(0, i64::MAX), Ok(()));
    }

    #[test]
    fn cursor_at_or_above_the_horizon_is_incremental() {
        assert_eq!(check_pull_cursor(10, 10), Ok(()));
        assert_eq!(check_pull_cursor(11, 10), Ok(()));
        assert_eq!(check_pull_cursor(1, 0), Ok(()));
    }

    #[test]
    fn cursor_below_the_horizon_requires_resync() {
        assert_eq!(
            check_pull_cursor(9, 10),
            Err(PullCursorError::ResyncRequired {
                horizon_revision: 10
            })
        );
        assert_eq!(
            check_pull_cursor(1, 2),
            Err(PullCursorError::ResyncRequired {
                horizon_revision: 2
            })
        );
    }

    #[test]
    fn horizon_detail_uses_the_camel_case_wire_name() {
        assert_eq!(HORIZON_REVISION_DETAIL, "horizonRevision");
    }

    #[test]
    fn negative_cursor_is_rejected() {
        assert_eq!(check_pull_cursor(-1, 0), Err(PullCursorError::Negative));
    }
}
