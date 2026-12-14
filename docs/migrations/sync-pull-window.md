# Pull with a window and a (revision, id) cursor

Three pull bugs lose rows silently:

- A push stamps one revision on several rows. A revision-only cursor that
  ends inside a revision skips the rest of it.
- Under READ COMMITTED a writer can commit between two table reads, so the
  client stores a cursor past a row it never saw.
- Each table query has its own `LIMIT`. Storing the highest last row across
  tables skips rows of a table that filled its limit lower down.

Replace `guard_pull_cursor` with `baukit_sync::pull::open_pull_window` as the
first call in the pull transaction. Read every table with

```sql
WHERE owner_id = $1 AND revision <= $2 AND (revision, id) > ($3, $4)
ORDER BY revision, id
LIMIT $5
```

binding `window.hi`, `window.after.revision` and `window.after.id`, and build
the response with `merge_pull_page`. Return the new cursor as both
`revision` and `id`. A client that still sends a bare revision maps to
`PullCursor::after_revision(n)`, which is safe.

`merge_pull_page` takes the per-table limit as `NonZeroUsize`. Keep the page
size in one constant, for example
`const PAGE_SIZE: NonZeroUsize = NonZeroUsize::MIN.saturating_add(99);`, and
bind `PAGE_SIZE.get()` as the SQL `LIMIT`. A zero limit would fill no table and
skip every row up to `hi`, so the type rejects it.

Test the endpoint with `baukit_test::check_pull_conformance` (two tables,
per-table limit 1, writes during paging).

## Answer resync_required

`guard_pull_cursor` refused only a cursor below the purge horizon. Since 0.31
`open_pull_window` also returns `resync_required` for a cursor above the owner's
counter. A client gets there after its account was deleted and created again, or
after a restore of an older database. Before, it pulled nothing until new writes
passed its cursor.

Every client must handle the 409 `resync_required`, or it stays stuck on this
answer. Clear the server-backed rows and write the zero cursor in one local
transaction, keep the pending writes, and pull from zero.
[Data and sync](../guide/data-and-sync.md) has the rule.

The check helps a recreated owner only until new writes pass the old cursor. If
an owner id can return, keep its counter and raise its purge horizon instead of
deleting the `sync_revisions` row.
