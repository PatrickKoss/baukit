//! Snapshot-safe pull windows with a `(revision, id)` tuple cursor.
//!
//! A revision can stamp several rows, so a cursor that only holds a revision
//! loses the rest of a revision when a page ends in the middle of it. A pull
//! also runs one statement per table, and under READ COMMITTED each statement
//! sees writes that committed after the previous one. [`open_pull_window`]
//! fixes both: it reads the owner's committed counter first and returns it as
//! the window's upper bound `hi`, and every table query pages with
//!
//! ```sql
//! WHERE owner_id = $1 AND revision <= $2 AND (revision, id) > ($3, $4)
//! ORDER BY revision, id
//! LIMIT $5
//! ```
//!
//! binding [`PullWindow::hi`], `after.revision` and `after.id`. Revision
//! allocation serializes on the counter row, so every write stamped at or
//! below a committed counter value has itself committed: rows up to `hi` are
//! visible to every later statement at either isolation level, and rows above
//! it wait for the next pull.
//!
//! Each table query has its own `LIMIT`, so tables stop at different
//! positions. Storing the highest position across tables skips the rows a
//! table cut off below it. [`merge_pull_page`] builds one page instead: it
//! cuts every table at the lowest last position among tables that filled
//! their limit and reports `more`.

use std::num::NonZeroUsize;

use baukit_trace::{always, sometimes};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::{
    horizon::{
        CursorPosition, FULL_RESYNC_CURSOR, PullCursorError, check_pass_position,
        check_pull_cursor, page_pass_horizon_at,
    },
    purge::{PullGuardError, purge_horizon},
};

/// Position after the last row a client applied.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct PullCursor {
    /// Revision of the last applied row.
    pub revision: i64,
    /// Id of the last applied row within `revision`.
    pub id: Uuid,
}

impl PullCursor {
    /// The cursor before every row, for a first or full pull.
    pub const START: Self = Self::after_revision(FULL_RESYNC_CURSOR);

    /// A cursor past every row stamped at or below `revision`.
    ///
    /// Converts a legacy revision-only cursor.
    #[must_use]
    pub const fn after_revision(revision: i64) -> Self {
        Self {
            revision,
            id: Uuid::max(),
        }
    }

    /// The cursor after `(revision, id)`, the last row of a page.
    #[must_use]
    pub const fn after_row(revision: i64, id: Uuid) -> Self {
        Self { revision, id }
    }

    /// Where the cursor stands for the checks in [`crate::horizon`].
    #[must_use]
    pub const fn position(&self) -> CursorPosition {
        if self.id.as_u128() == u128::MAX {
            CursorPosition::AfterRevision(self.revision)
        } else {
            CursorPosition::WithinRevision(self.revision)
        }
    }
}

/// Bounds of one pull, returned by [`open_pull_window`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PullWindow {
    /// The owner's committed revision counter when the window opened.
    pub hi: i64,
    /// Exclusive lower bound of the rows this pull returns.
    pub after: PullCursor,
    /// The owner's purge horizon when the window opened.
    pub horizon: i64,
}

impl PullWindow {
    /// The cursor a client stores once every table returned a short page.
    #[must_use]
    pub const fn drained_cursor(&self) -> PullCursor {
        PullCursor::after_revision(self.hi)
    }

    /// The `horizonRevision` to return with a page that ends at `next`.
    ///
    /// The client sends it back with `next` while its resync pass is below the
    /// horizon. See [`crate::horizon`].
    #[must_use]
    pub const fn pass_horizon(&self, next: &PullCursor) -> Option<i64> {
        page_pass_horizon_at(next.position(), self.horizon)
    }
}

/// One merged pull page from [`merge_pull_page`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergedPullPage<T> {
    /// Rows from every table in `(revision, id)` order.
    pub rows: Vec<T>,
    /// Cursor the client stores after applying `rows`.
    pub next: PullCursor,
    /// Whether rows remain at or below `hi`; the client pulls again.
    pub more: bool,
}

/// Merges per-table pages read with the same `limit` into one page.
///
/// Each table's rows must be in `(revision, id)` order, as the predicate in
/// the [module docs](self) returns them. A table that returned `limit` rows
/// may have more, so the page ends at the lowest last position among those
/// tables, rows above it are dropped, and `more` is set. When no table filled
/// its limit the page drains the window. `limit` is non-zero because a zero
/// limit fills no table and would drain the window without returning its rows.
#[must_use]
pub fn merge_pull_page<T>(
    window: &PullWindow,
    tables: Vec<Vec<T>>,
    limit: NonZeroUsize,
    position: impl Fn(&T) -> PullCursor,
) -> MergedPullPage<T> {
    let cut = tables
        .iter()
        .filter(|rows| rows.len() >= limit.get())
        .filter_map(|rows| rows.last().map(&position))
        .min();
    let mut rows: Vec<T> = tables
        .into_iter()
        .flatten()
        .filter(|row| cut.is_none_or(|cut| position(row) <= cut))
        .collect();
    rows.sort_by_key(|row| position(row));
    crate::metrics::record_pull_rows(rows.len());
    let page = match cut {
        Some(next) => MergedPullPage {
            rows,
            next,
            more: true,
        },
        None => MergedPullPage {
            rows,
            next: window.drained_cursor(),
            more: false,
        },
    };
    always!(page.next >= window.after, "sync.pull.cursor_never_regresses", {
        after_revision: window.after.revision,
        next_revision: page.next.revision
    });
    sometimes!(page.more, "sync.pull.page_cut");
    page
}

/// Opens a pull window: checks the cursor against the purge horizon and reads
/// the owner's high-water mark.
///
/// `pass_horizon` is the `horizonRevision` the client sent with `after`, the
/// value [`PullWindow::pass_horizon`] returned with the previous page of its
/// resync pass, or `None`. See [`check_pass_position`].
///
/// Call it first in the pull transaction and read every table in that same
/// transaction with the predicate from the [module docs](self). It takes
/// `FOR KEY SHARE` on the owner's counter row, which does not block
/// `next_revision` but keeps a purge out until the transaction ends. An owner
/// without a counter row has `hi = 0`.
///
/// The lock does block [`crate::current_revision_for_update`] and any other
/// `FOR UPDATE` on that row, so a push that uses one waits until the pull
/// commits. Read all rows and commit before you answer the client. Never await
/// a push of the same owner while the window is open: the push waits for the
/// pull and the pull for the push, and PostgreSQL reports no deadlock, because
/// only the push waits in the database.
///
/// A cursor above `hi` can only come from before the owner's counter was
/// erased and recreated. It gets `resync_required` instead of an empty page,
/// which would otherwise leave the client stuck behind a counter that restarted
/// at zero.
///
/// # Errors
///
/// Returns [`PullGuardError::Cursor`] for a negative, stale, or reset cursor and
/// [`PullGuardError::Database`] for any database error.
#[tracing::instrument(name = "sync pull", skip_all, err(level = "debug"))]
pub async fn open_pull_window(
    transaction: &mut Transaction<'_, Postgres>,
    owner_id: Uuid,
    after: PullCursor,
    pass_horizon: Option<i64>,
) -> Result<PullWindow, PullGuardError> {
    check_pull_cursor(after.revision, FULL_RESYNC_CURSOR)?;
    let hi = lock_counter(transaction, owner_id).await?;
    let horizon = purge_horizon(transaction, owner_id)
        .await?
        .unwrap_or(FULL_RESYNC_CURSOR);
    pull_window(after, pass_horizon, hi, horizon)
}

async fn lock_counter(
    transaction: &mut Transaction<'_, Postgres>,
    owner_id: Uuid,
) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar("SELECT last_revision FROM sync_revisions WHERE owner_id = $1 FOR KEY SHARE")
        .bind(owner_id)
        .fetch_optional(&mut **transaction)
        .await
}

/// Checks `after`, takes `FOR KEY SHARE` on the owner's counter row and
/// returns the purge horizon, which that lock keeps still until the
/// transaction ends.
#[cfg(feature = "trace-validation")]
pub(crate) async fn lock_pull_guard(
    transaction: &mut Transaction<'_, Postgres>,
    owner_id: Uuid,
    after: PullCursor,
) -> Result<i64, PullGuardError> {
    check_pull_cursor(after.revision, FULL_RESYNC_CURSOR)?;
    lock_counter(transaction, owner_id).await?;
    Ok(purge_horizon(transaction, owner_id)
        .await?
        .unwrap_or(FULL_RESYNC_CURSOR))
}

/// The owner's counter without a row lock, so it never waits.
#[cfg(feature = "trace-validation")]
pub(crate) async fn read_counter(
    transaction: &mut Transaction<'_, Postgres>,
    owner_id: Uuid,
) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar("SELECT last_revision FROM sync_revisions WHERE owner_id = $1")
        .bind(owner_id)
        .fetch_optional(&mut **transaction)
        .await
}

/// The window for `after` once the guard holds: `hi` is the counter it read.
pub(crate) fn pull_window(
    after: PullCursor,
    pass_horizon: Option<i64>,
    hi: Option<i64>,
    horizon: i64,
) -> Result<PullWindow, PullGuardError> {
    check_pass_position(after.position(), horizon, pass_horizon)?;
    let hi = hi.unwrap_or(FULL_RESYNC_CURSOR);
    if after.revision > hi {
        return Err(PullCursorError::ResyncRequired {
            horizon_revision: hi,
        }
        .into());
    }
    Ok(PullWindow { hi, after, horizon })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TWO: NonZeroUsize = NonZeroUsize::MIN.saturating_add(1);

    #[test]
    fn legacy_cursor_sorts_after_every_row_of_its_revision() {
        let row = PullCursor::after_row(7, Uuid::now_v7());
        assert!(PullCursor::after_revision(7) > row);
        assert!(PullCursor::after_revision(6) < row);
        assert!(PullCursor::START < PullCursor::after_row(1, Uuid::nil()));
    }

    #[test]
    fn merged_page_stops_at_the_lowest_full_table() {
        let window = PullWindow {
            hi: 9,
            after: PullCursor::START,
            horizon: 0,
        };
        let id = Uuid::nil();
        let notes = vec![(8, id), (9, id)];
        let tags = vec![(4, id), (5, id)];
        let page = merge_pull_page(&window, vec![notes, tags], TWO, |&(revision, id)| {
            PullCursor::after_row(revision, id)
        });
        assert_eq!(page.rows, vec![(4, id), (5, id)]);
        assert_eq!(page.next, PullCursor::after_row(5, id));
        assert!(page.more);
        baukit_test::assertions::check();
    }

    #[test]
    fn merged_page_drains_the_window_when_no_table_is_full() {
        let window = PullWindow {
            hi: 9,
            after: PullCursor::START,
            horizon: 0,
        };
        let page = merge_pull_page(
            &window,
            vec![vec![(3, Uuid::nil())], Vec::new()],
            TWO,
            |&(r, id)| PullCursor::after_row(r, id),
        );
        assert_eq!(page.next, PullCursor::after_revision(9));
        assert!(!page.more);
        baukit_test::assertions::check();
    }

    /// A zero limit used to return an empty, drained page and skip every row
    /// in the window. The smallest limit the type allows still pages.
    #[test]
    fn smallest_limit_returns_the_row_and_keeps_paging() {
        let window = PullWindow {
            hi: 9,
            after: PullCursor::START,
            horizon: 0,
        };
        let row = (1, Uuid::max());
        let page = merge_pull_page(&window, vec![vec![row]], NonZeroUsize::MIN, |&(r, id)| {
            PullCursor::after_row(r, id)
        });
        assert_eq!(page.rows, vec![row]);
        assert_eq!(page.next, PullCursor::after_row(1, Uuid::max()));
        assert!(page.more);
    }

    #[test]
    fn window_returns_the_pass_horizon_until_the_cursor_reaches_it() {
        let window = PullWindow {
            hi: 9,
            after: PullCursor::START,
            horizon: 6,
        };
        assert_eq!(
            window.pass_horizon(&PullCursor::after_row(5, Uuid::nil())),
            Some(6)
        );
        assert_eq!(
            window.pass_horizon(&PullCursor::after_row(6, Uuid::nil())),
            Some(6)
        );
        assert_eq!(window.pass_horizon(&PullCursor::after_revision(6)), None);
        assert_eq!(window.pass_horizon(&window.drained_cursor()), None);
    }

    /// One row version as `(revision, id, deleted)`.
    type Version = (i64, u128, bool);

    struct Server {
        rows: Vec<Version>,
        hi: i64,
        horizon: i64,
    }

    impl Server {
        fn pull(
            &self,
            after: PullCursor,
            pass_horizon: Option<i64>,
        ) -> Result<(MergedPullPage<Version>, Option<i64>), PullGuardError> {
            let window = pull_window(after, pass_horizon, Some(self.hi), self.horizon)?;
            let rows = self
                .rows
                .iter()
                .copied()
                .filter(|row| at(row) > after)
                .take(1)
                .collect();
            let page = merge_pull_page(&window, vec![rows], NonZeroUsize::MIN, at);
            let pass = window.pass_horizon(&page.next);
            Ok((page, pass))
        }
    }

    fn at(&(revision, id, _): &Version) -> PullCursor {
        PullCursor::after_row(revision, Uuid::from_u128(id))
    }

    /// Pulls from `START` until drained and returns the live ids.
    fn rebuild(server: &Server) -> Vec<u128> {
        const MAX_PULLS: usize = 10;
        let (mut after, mut pass) = (PullCursor::START, None);
        let mut live = Vec::new();
        for _ in 0..MAX_PULLS {
            let (page, next_pass) = server.pull(after, pass).expect("the pass goes on");
            live.extend(page.rows.iter().filter(|row| !row.2).map(|row| row.1));
            if !page.more {
                return live;
            }
            (after, pass) = (page.next, next_pass);
        }
        panic!("the rebuild did not finish in {MAX_PULLS} pulls");
    }

    #[test]
    fn a_purge_inside_a_paged_revision_requires_a_resync_that_finishes() {
        let mut server = Server {
            rows: vec![(2, 1, true), (2, 2, true), (2, 3, true)],
            hi: 2,
            horizon: 0,
        };
        let (page, pass) = server
            .pull(PullCursor::after_revision(1), None)
            .expect("nothing is purged yet");
        assert_eq!(page.next, PullCursor::after_row(2, Uuid::from_u128(1)));
        server.rows.clear();
        server.horizon = 2;

        assert!(matches!(
            server.pull(page.next, pass),
            Err(PullGuardError::Cursor(PullCursorError::ResyncRequired {
                horizon_revision: 2
            }))
        ));
        assert_eq!(rebuild(&server), Vec::<u128>::new());
        assert!(server.pull(PullCursor::after_revision(2), None).is_ok());
        baukit_test::assertions::check();
    }

    #[test]
    fn a_rebuild_whose_pages_end_at_the_horizon_finishes() {
        let server = Server {
            rows: vec![(1, 4, false), (2, 1, false), (2, 2, false), (3, 5, false)],
            hi: 3,
            horizon: 2,
        };
        assert_eq!(rebuild(&server), vec![4, 1, 2, 5]);
        baukit_test::assertions::check();
    }
}
