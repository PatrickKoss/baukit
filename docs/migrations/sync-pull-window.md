# Pull with a window and a (revision, id) cursor

`baukit_sync::purge::guard_pull_cursor` is gone since 0.52. `baukit_sync::pull::open_pull_window` replaces it.
The guard checked the cursor but gave no upper bound, and four orders lose rows or deletions with it:

- A push stamps one revision on several rows. A revision-only cursor that ends inside a revision skips the rest
  of it.
- Under READ COMMITTED a writer can commit between two statements of the pull. The client then stores a cursor
  past a row it never saw.
- Each table query has its own `LIMIT`. Storing the highest last row across tables skips rows of a table that
  filled its limit lower down.
- A purge runs between two pages of a full resync, and the server checks the later pages with cursor 0. The
  client keeps a row that an earlier page returned and whose tombstone is gone.

## Replace the call

Before:

```rust
let mut tx = pool.begin().await?;
guard_pull_cursor(&mut tx, owner_id, if full_resync { 0 } else { since }).await?;
let notes = sqlx::query("SELECT ... WHERE owner_id = $1 AND revision > $2 ORDER BY revision LIMIT $3");
let tags = sqlx::query("SELECT ... WHERE owner_id = $1 AND revision > $2 ORDER BY revision LIMIT $3");
let next = sqlx::query_scalar("SELECT last_revision FROM sync_revisions WHERE owner_id = $1");
tx.commit().await?;
```

After:

```rust
let mut tx = pool.begin().await?;
let window = open_pull_window(&mut tx, owner_id, after, pass_horizon).await?;
// Once per table, bound to owner_id, window.hi, window.after.revision, window.after.id and PAGE_SIZE.get():
let table = sqlx::query(
    "SELECT ... WHERE owner_id = $1 AND revision <= $2 AND (revision, id) > ($3, $4)
     ORDER BY revision, id LIMIT $5",
);
tx.commit().await?;
let page = merge_pull_page(&window, vec![notes, tags], PAGE_SIZE, position);
let horizon_revision = window.pass_horizon(&page.next);
```

The [baukit-sync README](../../rust/crates/baukit-sync/README.md#guarding-pulls) has the whole function, with
the error mapping, and compiles in the tests.

- `after` is `PullCursor::after_row(revision, id)` from the request, or `PullCursor::START` for the first pull.
- Return `page.next` as `revision` and `id`, `page.more`, and `horizon_revision` as `horizonRevision`. The next
  request sends the first two and `horizonRevision` back.
- A single `UNION ALL` over all tables may keep one `LIMIT`, if it has the same predicate and orders the whole
  result by `(revision, id)`. Pass it to `merge_pull_page` as one table.
- `merge_pull_page` takes the per-table limit as `NonZeroUsize`. Keep the page size in one constant, for example
  `const PAGE_SIZE: NonZeroUsize = NonZeroUsize::MIN.saturating_add(99);`. A zero limit would fill no table and
  skip every row up to `hi`, so the type rejects it.

## Transaction and isolation

- Make `open_pull_window` the first call in the pull's transaction and read all rows in that transaction. It
  works at READ COMMITTED and at REPEATABLE READ.
- Run everything that writes synced rows during a pull, such as a delivery that allocates revisions, before
  `open_pull_window`. Rows above `window.hi` wait for the next pull.
- Read everything, commit, and only then answer the client. The open window does not block `next_revision`. It
  does block `current_revision_for_update` and every other `FOR UPDATE` on the owner's counter row, so a push of
  the same owner that uses one waits until the pull commits.
- Never await a push of the same owner while the window is open, for example in a test hook. Each waits for the
  other, and PostgreSQL reports no deadlock, because only the push waits in the database.
- Delete the statement that read `last_revision` for the answer. The cursor comes from `merge_pull_page`.
- `open_pull_window` takes `FOR KEY SHARE` on the owner's counter row, which PostgreSQL refuses in a READ ONLY
  transaction. Make that transaction read-write. A pull that has to stay READ ONLY needs REPEATABLE READ. Read
  the counter and `purge_horizon` first, check the cursor with `check_pass_position`, refuse one above the
  counter, and use the counter as the upper bound. The one snapshot then does the work of the lock.

## Cursors that devices already hold

A device that stored a bare revision `n` keeps it. Map it to `PullCursor::after_revision(n)`, which stands after
every row of revision `n`. It does not bring back a row that the old pull skipped. If that may have happened, let
the devices pull once from zero.

A device that is in the middle of a full resync while the server is updated has no `horizonRevision`. Below the
purge horizon it gets `resync_required` and starts again from zero.

## Replace a full resync flag

If the request has a flag that makes the server check cursor 0 on every page, delete it. The client sends the
cursor without an id and no `horizonRevision` for the first page. From then on it stores `horizonRevision` with
its cursor and sends both back. A purge during the pass raises the horizon, the next page answers
`resync_required`, and the client clears its server-backed rows and starts again from zero. The client must
accept that answer during a resync too.

Without `horizonRevision` the opposite happens. A pass that needs more than one page below the horizon gets
`resync_required` for its second page every time and never finishes.

## Answer resync_required

`guard_pull_cursor` refused only a cursor below the purge horizon. `open_pull_window` also returns
`resync_required` for a cursor above the owner's counter. A client gets there after its account was deleted and
created again, or after a restore of an older database. Before, it pulled nothing until new writes passed its
cursor.

Every client must handle the 409 `resync_required`, or it stays stuck on this answer. Clear the server-backed
rows and write the zero cursor in one local transaction, keep the pending writes, and pull from zero.
[Data and sync](../guide/data-and-sync.md) has the rule.

The check helps a recreated owner only until new writes pass the old cursor. If an owner id can return, keep its
counter and raise its purge horizon instead of deleting the `sync_revisions` row.

## Purge by the time of the server

The purge deletes tombstones whose time is before the cutoff. If the product stores the time that the client
sent, two things go wrong. A device that was offline longer than the retention pushes a deletion, and the next
purge removes it at once, so every other device needs a full resync. A device whose clock runs ahead pushes one
that the purge keeps until that time comes.

Look at the push code of every table in the `TombstoneTable` list. If `deleted_at` is `now()` there, or the
server's clock, nothing changes. If it comes from the request and nobody reads it, write `now()` instead. If
users see it, add a second column for the purge:

```sql
ALTER TABLE notes ADD COLUMN tombstoned_at TIMESTAMPTZ;
UPDATE notes SET tombstoned_at = now() WHERE deleted_at IS NOT NULL;
ALTER TABLE notes ADD CONSTRAINT notes_tombstoned_at_check
    CHECK ((deleted_at IS NULL) = (tombstoned_at IS NULL));
CREATE INDEX notes_tombstoned_at_idx ON notes (tombstoned_at) WHERE tombstoned_at IS NOT NULL;
```

The `UPDATE` starts the retention again for old tombstones, because nothing says when the server got them. Every
statement that sets or clears `deleted_at` does the same with the new column. The constraint rejects one that
forgets it, so stop the old version before you migrate:

```sql
UPDATE notes SET deleted_at = $1, tombstoned_at = now(), revision = $2 WHERE owner_id = $3 AND id = $4;
```

The selector then reads `WHERE tombstoned_at < $1 ORDER BY tombstoned_at, id`. Keep `deleted_at` in the pull.

A default on the column is right only in a table that gets a row when something is deleted, such as
`note_deletions (..., recorded_at TIMESTAMPTZ NOT NULL DEFAULT now())`. In a table with live rows,
`DEFAULT now()` stores when the row was created, and the purge takes a new deletion of an old row at once.

## Prove it

Run both checks of `baukit-test` against the product's own SQL and a real PostgreSQL:

- `check_pull_conformance` writes several rows per revision into two tables and overwrites them while it pages
  with a limit of 1 per table. The replica must equal the source.
- `check_purge_horizon_conformance` covers the purge. Since 0.52 its adapter needs `pull_page`, one page of a
  full resync, `Position`, what the client stores after a page, and `push_deletion`, a deletion through the
  product's push with the time the client claims. The check fails if a pass below the horizon
  never finishes, and if a pass goes on after a purge between two of its pages, and if the client's time decides when
  a deletion is purged.
