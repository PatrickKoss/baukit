# M-19 GrantRevoke

The stored grant of one OAuth client, the requests that use it, and a user who revokes it, takes a permission
away or connects the client again. A request can wait for minutes between the check at the door and its
write, and a write can queue a job that runs hours later.

## The protocol

1. The door reads the row of the client's current grant and remembers the id of that grant.
2. The transaction that writes reads the row with that id again, with `FOR SHARE`, and rolls back when the
   grant ended or lost the permission. The lock keeps the row as it is until the commit.
3. A job stores the id of the grant. The transaction that does its work reads the row in the same way. When
   the grant ended, the job ends as cancelled.

A reconnect gives a new id, so a request or a job from before the revoke does not come back to life.

## What maps to what

| Model | Code |
|---|---|
| `cur`, `status`, `allow` | the rows of `client_grants` |
| `Check` | `GrantCheck::caller`, then `enforce_access` or the permission check of an MCP tool |
| `Commit` | a write that ends with `Caller::recheck` and its commit. The row lock makes them one step |
| `RunJob` | a job handler that calls `recheck_credential` with the stored `Via` before its commit |
| `Change`, `Revoke`, `Reconnect` | the methods of `ClientGrantService` |
| `Expire` | the clock passes `expires_at` |

## Invariants

- `NoReadAfterRevoke`: a request that arrives after a revoke, the expiry or the loss of the permission does
  not pass the door.
- `NoWriteAfterRevoke`: a write does not commit after any of them, also when the client is connected again.
- `NoJobAfterRevoke`: the same for the work of a job.

## Configs

| Config | Expect |
|---|---|
| `GrantRevoke.cfg` | pass |
| `GrantRevoke_cached_current.cfg` | violation of `NoReadAfterRevoke`: a replica trusts a remembered grant |
| `GrantRevoke_door_current.cfg` | violation of `NoWriteAfterRevoke`: nothing reads the row again before the write |
| `GrantRevoke_naive_current.cfg` | violation of `NoWriteAfterRevoke`: the write asks whether the client has some active grant, and a reconnect after the revoke says yes |

## Limits

- An answer that the door let through can still reach the client after the revoke. The user's revoke stops new
  requests and later writes, and does not call back a response.
- A mail or a call to another service is no write in the database. The check belongs into the transaction that
  claims the send, and what was sent stays sent.
- An API token has the same second check for its revoke and its expiry. Its permissions never change and it is
  never connected again, so the model has no separate actions for it.

## Trace validation

`grant_revoke_trace_matches_the_model` in `baukit-auth` runs requests, writes, jobs and the user's changes in a
seeded random order against PostgreSQL. It also asserts that a refused write leaves no row.

| Golden | Verdict |
|---|---|
| `revoke_between_check_and_write.ndjson` | accepted. The write and the job of the old grant are refused, and the new grant works |
| `write_after_revoke_rejected_at_4.ndjson` | rejected at the write |
| `write_after_reconnect_rejected_at_6.ndjson` | rejected at a write that uses the grant from before the reconnect |
| `job_after_permission_removed_rejected_at_5.ndjson` | rejected at the job |
