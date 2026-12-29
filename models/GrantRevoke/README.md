# M-19 GrantRevoke

The stored grant of one OAuth client, the requests that use it, and a user who revokes it, takes a permission
away, limits the client to chosen objects or connects it again. A request can wait for minutes between the check at the door and its
write, and a write can queue a job that runs hours later.

## The protocol

1. The door reads the row of the client's current grant and remembers the id of that grant.
2. The transaction that writes reads the row with that id again, with `FOR SHARE`, and rolls back when the
   grant ended or lost the permission. The lock keeps the row as it is until the commit.
3. A job stores the id of the grant. The transaction that does its work reads the row in the same way. When
   the grant ended, the job ends as cancelled.

4. The user can limit a grant to chosen objects. The door refuses a request for any other object. A write and
   a job name every object they touch, a move both containers, and the read of step 2 compares them with the
   selection in the row. So a selection that the user makes smaller during a request stops the write.

A reconnect gives a new id and a grant without a selection, so a request or a job from before the revoke does not come back to life.

## What maps to what

| Model | Code |
|---|---|
| `cur`, `status`, `allow` | the rows of `client_grants` |
| `chosen` | the selection in the row of the grant. All objects stand for a grant without one |
| `touches` | the objects that a request names, or their containers |
| `Check` | `GrantCheck::caller`, then `enforce_access` or the permission check of an MCP tool |
| `Commit` | a write that ends with `Caller::recheck` or `Caller::recheck_objects` and its commit. The row lock makes them one step |
| `RunJob` | a job handler that calls `recheck_credential` or `recheck_credential_objects` with the stored `Via` before its commit |
| `Narrow`, `Widen` | the user takes objects out of the selection or adds some. It is a `ClientGrantService::change` with other `resources` |
| `Change`, `Revoke`, `Reconnect` | the methods of `ClientGrantService` |
| `Expire` | the clock passes `expires_at` |

## Invariants

- `NoReadAfterRevoke`: a request that arrives after a revoke, the expiry or the loss of the permission does
  not pass the door.
- `NoWriteAfterRevoke`: a write does not commit after any of them, also when the client is connected again.
- `NoJobAfterRevoke`: the same for the work of a job.
- `NoReadOutsideSelection`: a request passes the door only when the selection holds all its objects.
- `NoWriteOutsideSelection`: no write and no job commits when one of its objects is outside the selection that
  the row holds at that moment.

## Configs

| Config | Expect |
|---|---|
| `GrantRevoke.cfg` | pass |
| `GrantRevoke_cached_current.cfg` | violation of `NoReadAfterRevoke`: a replica trusts a remembered grant |
| `GrantRevoke_door_current.cfg` | violation of `NoWriteAfterRevoke`: nothing reads the row again before the write |
| `GrantRevoke_naive_current.cfg` | violation of `NoWriteAfterRevoke`: the write asks whether the client has some active grant, and a reconnect after the revoke says yes |
| `GrantRevoke_unselected_current.cfg` | violation of `NoWriteOutsideSelection`: the write reads the row again and does not compare its objects with the selection |

## Limits

- An answer that the door let through can still reach the client after the revoke. The user's revoke stops new
  requests and later writes, and does not call back a response.
- A mail or a call to another service is no write in the database. The check belongs into the transaction that
  claims the send, and what was sent stays sent.
- An API token has the same second check for its revoke and its expiry. Its permissions never change and it is
  never connected again, so the model has no separate actions for it.

- A new object is no step here. Without a selection a client may touch objects that do not exist yet, with one
  it may not. The model has a fixed set of objects and does not show that difference.

## Trace validation

The log names the two notebooks of the test `o1` and `o2`. Both stand for a grant without a selection and for
one that names both.

`grant_revoke_trace_matches_the_model` in `baukit-auth` runs requests, writes, jobs and the user's changes in a
seeded random order against PostgreSQL. It also asserts that a refused write leaves no row.

| Golden | Verdict |
|---|---|
| `revoke_between_check_and_write.ndjson` | accepted. The write and the job of the old grant are refused, and the new grant works |
| `write_after_revoke_rejected_at_4.ndjson` | rejected at the write |
| `write_after_reconnect_rejected_at_6.ndjson` | rejected at a write that uses the grant from before the reconnect |
| `narrow_between_check_and_write.ndjson` | accepted. A write and a job that touch the object that the user took away are refused, the others go on |
| `write_after_narrow_rejected_at_4.ndjson` | rejected at a write to both objects after the user took one away |
| `job_after_permission_removed_rejected_at_5.ndjson` | rejected at the job |
