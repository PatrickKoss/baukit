//! An in-memory sync store held equal to the PostgreSQL reference schema.

use std::{
    collections::{BTreeMap, HashMap},
    num::NonZeroUsize,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use uuid::Uuid;

use crate::{
    horizon::{FULL_RESYNC_CURSOR, check_pull_cursor},
    pull::{MergedPullPage, PullCursor, merge_pull_page, pull_window},
    purge::PullGuardError,
};

/// One synced row as a pull returns it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MemorySyncRow {
    /// Revision that stamped the row's last write.
    pub revision: i64,
    /// Row id, unique per owner and table.
    pub id: Uuid,
    /// The product value.
    pub value: i64,
    /// Whether the row is a tombstone.
    pub deleted: bool,
}

/// One write of [`MemorySyncStore::write`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MemorySyncWrite {
    /// Row id.
    pub id: Uuid,
    /// The product value.
    pub value: i64,
    /// Whether the write deletes the row and leaves a tombstone.
    pub deleted: bool,
}

/// One pull page with the `horizonRevision` to send back with its cursor.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MemoryPullPage {
    /// The merged page.
    pub page: MergedPullPage<MemorySyncRow>,
    /// See [`crate::pull::PullWindow::pass_horizon`].
    pub pass_horizon: Option<i64>,
}

/// A failure of [`MemorySyncStore`].
#[derive(Debug, thiserror::Error)]
pub enum MemorySyncError {
    /// The owner has no revision counter, as `next_revision` reports with `RowNotFound`.
    #[error("owner has no revision counter")]
    UnknownOwner,
    /// The table index is outside the tables the store was created with.
    #[error("table index out of range")]
    UnknownTable,
    /// The pull guard refused the cursor.
    #[error(transparent)]
    Pull(#[from] PullGuardError),
}

/// Per-owner revision counters, purge horizons and synced tables held in memory, behind
/// the `test-support` feature.
///
/// It follows the reference schema: `sync_revisions`, `sync_purge_horizons` and product
/// tables keyed by `(owner_id, id)` with a `revision` column, written through
/// [`crate::next_revision`] and pulled through [`crate::pull::open_pull_window`] and
/// [`merge_pull_page`]. `tests/adapter_vs_fake.rs` holds it equal to that schema on
/// generated command streams.
///
/// Every call runs under one lock, so a pull sees no write that commits between its table
/// reads. The PostgreSQL window gives the same result at READ COMMITTED, which is what the
/// streams compare. Clones share one store.
#[derive(Clone, Debug)]
pub struct MemorySyncStore {
    tables: usize,
    owners: Arc<Mutex<HashMap<Uuid, Owner>>>,
}

#[derive(Debug, Default)]
struct Owner {
    last_revision: i64,
    horizon: Option<i64>,
    tables: Vec<BTreeMap<Uuid, MemorySyncRow>>,
}

impl MemorySyncStore {
    /// Creates a store with `tables` synced tables and no owners.
    #[must_use]
    pub fn new(tables: usize) -> Self {
        Self {
            tables,
            owners: Arc::default(),
        }
    }

    fn owners(&self) -> MutexGuard<'_, HashMap<Uuid, Owner>> {
        self.owners.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Creates the owner's revision counter if it does not exist yet, as
    /// [`crate::ensure_owner`] does.
    pub fn ensure_owner(&self, owner: Uuid) {
        let tables = self.tables;
        self.owners().entry(owner).or_insert_with(|| Owner {
            tables: vec![BTreeMap::new(); tables],
            ..Owner::default()
        });
    }

    /// Upserts `writes` into `table` under one new revision and returns it.
    ///
    /// # Errors
    ///
    /// [`MemorySyncError::UnknownOwner`] without a counter and
    /// [`MemorySyncError::UnknownTable`] for a table index out of range. Nothing changes then.
    pub fn write(
        &self,
        owner: Uuid,
        table: usize,
        writes: &[MemorySyncWrite],
    ) -> Result<i64, MemorySyncError> {
        let mut owners = self.owners();
        let state = owners
            .get_mut(&owner)
            .ok_or(MemorySyncError::UnknownOwner)?;
        let revision = state.last_revision.saturating_add(1);
        let rows = state
            .tables
            .get_mut(table)
            .ok_or(MemorySyncError::UnknownTable)?;
        for write in writes {
            rows.insert(
                write.id,
                MemorySyncRow {
                    revision,
                    id: write.id,
                    value: write.value,
                    deleted: write.deleted,
                },
            );
        }
        state.last_revision = revision;
        Ok(revision)
    }

    /// Deletes every row of the owner, keeps the counter and raises the purge horizon to a
    /// new revision past every cursor a client may hold.
    ///
    /// # Errors
    ///
    /// [`MemorySyncError::UnknownOwner`] without a counter.
    pub fn erase_rows_keeping_counter(&self, owner: Uuid) -> Result<(), MemorySyncError> {
        let mut owners = self.owners();
        let state = owners
            .get_mut(&owner)
            .ok_or(MemorySyncError::UnknownOwner)?;
        state.tables.iter_mut().for_each(BTreeMap::clear);
        state.last_revision = state.last_revision.saturating_add(1);
        state.horizon = Some(state.last_revision);
        Ok(())
    }

    /// Deletes the owner's counter, horizon and rows, then creates a fresh counter at zero.
    pub fn erase_owner(&self, owner: Uuid) {
        self.owners().remove(&owner);
        self.ensure_owner(owner);
    }

    /// Serves one merged page after `after`, reading every table with `limit`.
    ///
    /// # Errors
    ///
    /// [`MemorySyncError::Pull`] for a negative, stale or reset cursor.
    pub fn pull(
        &self,
        owner: Uuid,
        after: PullCursor,
        pass_horizon: Option<i64>,
        limit: NonZeroUsize,
    ) -> Result<MemoryPullPage, MemorySyncError> {
        check_pull_cursor(after.revision, FULL_RESYNC_CURSOR).map_err(PullGuardError::from)?;
        let owners = self.owners();
        let state = owners.get(&owner);
        let hi = state.map(|state| state.last_revision);
        let horizon = state
            .and_then(|state| state.horizon)
            .unwrap_or(FULL_RESYNC_CURSOR);
        let window = pull_window(after, pass_horizon, hi, horizon)?;
        let per_table = state.map_or_else(Vec::new, |state| {
            state
                .tables
                .iter()
                .map(|rows| {
                    let mut page: Vec<MemorySyncRow> = rows
                        .values()
                        .filter(|row| {
                            row.revision <= window.hi
                                && PullCursor::after_row(row.revision, row.id) > window.after
                        })
                        .copied()
                        .collect();
                    page.sort_by_key(|row| (row.revision, row.id));
                    page.truncate(limit.get());
                    page
                })
                .collect()
        });
        let page = merge_pull_page(&window, per_table, limit, |row: &MemorySyncRow| {
            PullCursor::after_row(row.revision, row.id)
        });
        Ok(MemoryPullPage {
            pass_horizon: window.pass_horizon(&page.next),
            page,
        })
    }
}
