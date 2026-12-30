//! The pull check against an in-memory server with the bugs it has to find.

use std::{convert::Infallible, sync::Mutex};

use super::*;

const TWO_TABLES: NonZeroUsize = NonZeroUsize::new(2).expect("two is not zero");
const THREE_TABLES: NonZeroUsize = NonZeroUsize::new(3).expect("three is not zero");
const LIMIT_TWENTY: NonZeroU32 = NonZeroU32::new(20).expect("twenty is not zero");

#[derive(Clone, Copy)]
enum Merge {
    /// The page ends at the smallest last row of the tables that filled their limit.
    LowestCut,
    /// The page ends at the highest last row, past rows that a fuller table still holds.
    HighestCut,
    /// The pull reads these many tables and forgets the others.
    ReadsOnly(usize),
}

#[derive(Default)]
struct Rows {
    revision: i64,
    tables: BTreeMap<usize, BTreeMap<Uuid, PulledRow>>,
}

struct Server {
    rows: Mutex<Rows>,
    merge: Merge,
}

impl Server {
    fn new(merge: Merge) -> Self {
        Self {
            rows: Mutex::default(),
            merge,
        }
    }
}

const fn key(row: &PulledRow) -> PullConformanceCursor {
    (row.revision, row.id)
}

impl PullConformanceAdapter for Server {
    type Error = Infallible;

    async fn create_owner(&self) -> Result<Uuid, Infallible> {
        Ok(Uuid::now_v7())
    }

    async fn write(
        &self,
        _owner: Uuid,
        table: usize,
        rows: &[(Uuid, i64)],
    ) -> Result<(), Infallible> {
        let mut stored = self.rows.lock().expect("no writer panicked");
        stored.revision += 1;
        let revision = stored.revision;
        let table = stored.tables.entry(table).or_default();
        table.extend(rows.iter().map(|&(id, value)| {
            let row = PulledRow {
                revision,
                id,
                value,
            };
            (id, row)
        }));
        Ok(())
    }

    async fn pull(
        &self,
        _owner: Uuid,
        after: PullConformanceCursor,
        limit: u32,
    ) -> Result<PullConformancePage, Infallible> {
        let stored = self.rows.lock().expect("no writer panicked");
        let limit = usize::try_from(limit).expect("a limit fits in memory");
        let tables = match self.merge {
            Merge::ReadsOnly(tables) => tables,
            Merge::LowestCut | Merge::HighestCut => usize::MAX,
        };
        let mut rows = Vec::new();
        let mut cuts = Vec::new();
        for table in stored.tables.values().take(tables) {
            let mut later: Vec<PulledRow> = table
                .values()
                .filter(|row| key(row) > after)
                .copied()
                .collect();
            later.sort_by_key(key);
            later.truncate(limit);
            if later.len() == limit {
                cuts.extend(later.last().map(key));
            }
            rows.extend(later);
        }
        let cut = match self.merge {
            Merge::HighestCut => cuts.into_iter().max(),
            Merge::LowestCut | Merge::ReadsOnly(_) => cuts.into_iter().min(),
        };
        let next = cut.unwrap_or((stored.revision, Uuid::max()));
        rows.retain(|row| key(row) <= next);
        rows.sort_by_key(key);
        Ok(PullConformancePage {
            rows,
            next,
            more: cut.is_some(),
        })
    }
}

fn is_mismatch(result: &Result<(), PullConformanceError>) -> bool {
    matches!(result, Err(PullConformanceError::ReplicaMismatch { .. }))
}

#[tokio::test]
async fn a_page_that_merges_any_number_of_tables_passes() {
    for tables in [NonZeroUsize::MIN, TWO_TABLES, THREE_TABLES] {
        for limit in [NonZeroU32::MIN, LIMIT_TWENTY] {
            let options = PullConformanceOptions::default()
                .with_tables(tables)
                .with_limit(limit);
            assert_pull_conformance_with(&Server::new(Merge::LowestCut), options).await;
        }
    }
}

#[tokio::test]
async fn a_table_that_the_pull_forgets_is_found() {
    let options = PullConformanceOptions::default().with_tables(THREE_TABLES);
    let result = check_pull_conformance_with(&Server::new(Merge::ReadsOnly(2)), options).await;
    assert!(is_mismatch(&result), "{result:?}");
}

#[tokio::test]
async fn a_cursor_past_a_full_table_is_found_at_every_limit() {
    for limit in [NonZeroU32::MIN, LIMIT_TWENTY] {
        let options = PullConformanceOptions::default()
            .with_tables(THREE_TABLES)
            .with_limit(limit);
        let result = check_pull_conformance_with(&Server::new(Merge::HighestCut), options).await;
        assert!(is_mismatch(&result), "limit {limit}: {result:?}");
    }
}

#[tokio::test]
async fn a_page_above_the_limit_is_found() {
    struct IgnoresLimit(Server);

    impl PullConformanceAdapter for IgnoresLimit {
        type Error = Infallible;

        async fn create_owner(&self) -> Result<Uuid, Infallible> {
            self.0.create_owner().await
        }

        async fn write(
            &self,
            owner: Uuid,
            table: usize,
            rows: &[(Uuid, i64)],
        ) -> Result<(), Infallible> {
            self.0.write(owner, table, rows).await
        }

        async fn pull(
            &self,
            owner: Uuid,
            after: PullConformanceCursor,
            limit: u32,
        ) -> Result<PullConformancePage, Infallible> {
            self.0.pull(owner, after, limit + 1).await
        }
    }

    let options = PullConformanceOptions::default()
        .with_tables(NonZeroUsize::MIN)
        .with_limit(LIMIT_TWENTY);
    let server = IgnoresLimit(Server::new(Merge::LowestCut));
    let result = check_pull_conformance_with(&server, options).await;
    assert_eq!(result, Err(PullConformanceError::PageOrder));
}
