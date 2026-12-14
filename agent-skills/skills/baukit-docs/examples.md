# What good looks like

One short example per doc type. Copy the shape, not the words.

## `docs/README.md`

In the real file every entry is a Markdown link to its path. The example shows each path as code because baukit's link checker also reads code blocks.

```markdown
# Notes app docs

Every file under `docs/` is linked from this page or from an index it links to.

## Operators

- Incident response, `incident-response.md`, says who reports what to whom, and by when.
- Runbooks, `runbooks/`, hold one page per alert.

## Security and compliance

- Threat model, `threat-model.md`, lists every trust boundary and its controls.

## Developers

- Architecture decision records, `adr/README.md`, say why the product is built the way it is.
- Architecture, `architecture.md`, shows the containers, data flows and interfaces.

## Users

- Sharing notes, `sharing.md`, explains who can see a shared note and how to revoke it.
```

## ADR

```markdown
# ADR 0004: Shared notes are read-only links that expire after 30 days

## Status

Accepted, 2026-12-07.

## Context

Users asked to show a note to someone without an account. Edit links would need a second
authorization model.

## Decision

`POST /notes/{id}/links` creates a read-only link with a random 128-bit token and a 30-day expiry.
The token is stored hashed. `GET /shared/{token}` serves the note without a session.

## Enforced by

`backend/crates/notes-api/tests/shared_links.rs`: an expired token answers 404, a second
principal cannot create a link for a note it does not own.

## Consequences

Recipients cannot edit. Revoking a link deletes its row.

## History

None.
```

## Plan in `docs/plans/<slug>.md`

```markdown
# Offline attachments

Issue: https://github.com/example/notes/issues/41
End: 2026-02-28

Goal: attachments open offline on mobile.

- [x] Store attachment blobs in Expo SQLite, keyed by owner.
- [ ] Evict blobs over the storage budget, oldest first.
- [-] Web support. Dropped: the web app stays online-only (ADR 0006).
```

The end date is at most 60 days away. Delete the plan when the last `[ ]` turns into `[x]` or `[-]`.

## Runbook in `docs/runbooks/<alert-slug>.md`

```markdown
# NotesSyncLagHigh

The alert fires when the p95 time from write to pull passes 60 s for 10 minutes.

## Check

1. Open the sync dashboard and compare pull latency with write rate.
2. `kubectl -n notes logs deploy/notes-api | grep open_pull_window` shows slow pull windows.

## Fix

- A slow query: check `pg_stat_statements` for the pull query and its index.
- A stuck worker: restart it with `kubectl -n notes rollout restart deploy/notes-worker`.

## Escalate

Page the backend owner when lag passes 10 minutes or rows are missing after a pull.
```

## Feature guide

```markdown
# Sharing notes

A shared link lets anyone with it read one note for 30 days. Open the note, choose Share, then
Copy link. To stop sharing, choose Share, then Revoke. The link stops working at once.
```

## API note

```markdown
# Pull ordering

`GET /sync/notes` returns rows in `(revision, id)` order. A client that stores the last
`revision` and `id` it saw and passes them back never misses a row, even when two rows share a
revision. OpenAPI cannot state ordering, so it lives here. The schema is `backend/openapi.json`.
```

## Threat model row

```markdown
| Shared links | product content | `GET /shared/{token}`; token hashed, 30-day expiry, read-only | `shared_links.rs` expiry and cross-owner tests |
```
