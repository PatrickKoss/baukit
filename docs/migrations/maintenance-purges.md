# Purge every expiring table with one maintenance run

The generated backend now has one list of purges, and the worker or a CronJob runs it daily. `baukit check
maintenance` fails for a table that expires and has no purge. [ADR 0043](../adr/0043-maintenance-purges.md) has the
reasons.

## Add the purge list

1. Copy `backend/crates/<app>-bin/src/maintenance.rs` from a freshly generated product and export it in the
   crate's `lib.rs`. Enable the feature `maintenance` of `baukit-ops`.
2. Merge the list of every crate whose tables you migrated:

   | Table | Purges | A row goes |
   |---|---|---|
   | `api_tokens` | `baukit_auth::purges(pool)` | 30 days after the token expired or was revoked |
   | `credential_usage` | `baukit_auth::purges(pool)` | 30 days after the day it counts |
   | `spend_holds` | `baukit_auth::purges(pool)` | 30 days after the day it counts for |
   | `pending_actions` | `baukit_auth::purges(pool)` | 30 days after the user decided or it expired. An expired action loses its payload in the next run |
   | `baukit_auth_browser_sessions` | `baukit_auth::purges(pool)` | 24 hours after the session expired or was revoked |
   | `baukit_auth_erased_sessions` | `baukit_auth::purges(pool)` | at its `expires_at`, the earlier one of the idle end and the absolute end of the session that a profile erasure ended |
   | `job_outbox` | `PostgresJobStore::purges(FINISHED_JOB_RETENTION)` on a store with your retained kinds | 30 days after the job succeeded or was cancelled |
   | `data_subject_operations` | `baukit_data_subject::purges(pool)` | at its `purge_after`, never while pending |
   | `data_subject_export_parts` | `baukit_data_subject::purges(pool)` | at its `expires_at` |
   | `push_delivery_claims` | `baukit_push::purges(pool)` | 30 days after its `local_date` |
   | `push_pending_receipts` | `baukit_push::purges(pool)` | 24 hours after the push was sent |
   | `oauth_states`, `oauth_states_used` | `baukit_integrations::oauth_state::postgres::purges(pool)` | at its `expires_at` |
   | `platform_inbound_receipts` | `baukit_suite::platform::purges(pool)` | 30 days after it was received |
   | `platform_member_people` | the recurring job `baukit_suite::platform::member_copy::member_sweep()` in the worker, not an entry of `Purges` | one day after the last write about the person |
   | `baukit_audit_entries` | `baukit_audit::purges(log, policy)` | after 400 days, consent entries 3 years after the consent ends, billing entries 10 years after the end of their year, with `RetentionPolicy::default()` |
   | `baukit_activity_entries` | `baukit_audit::activity_purges(PostgresActivityLog::new(pool))` | after 400 days |
   | `baukit_activity_requests`, `baukit_activity_request_parts` | `baukit_audit::activity_request_purges(pool)` | a request 30 days after it was made, its result after 7 days |
   | synced tables with tombstones | `baukit_sync::purge::tombstone_purges(pool, TABLES, retention)` | after `retention`, which the template sets to 90 days |

   Before you purge the tombstones of synced tables, make every client rebuild on a 409 `resync_required`, as
   [Data and sync](../guide/data-and-sync.md) describes. A device that was offline for longer than the retention
   gets that answer on every pull and stays stuck without it. Until all installed clients can do it,
   [keep the tombstones](#keep-a-table).

3. Add your own tables with `Purges::with("table", |now| ...)`. The closure deletes one batch and returns
   `PurgeBatch::of(deleted, limit)`, which says whether another batch may follow.
4. Remove your own jobs for these tables.

The first run deletes the rows that piled up, in batches of 1000. The deleted rows do not come back, so compare
the last column with your privacy notice first. To change one, drop the entry and add your own:

```rust,ignore
baukit_push::purges(pool)
    .without("push_delivery_claims")
    .with("push_delivery_claims", move |now| purge_old_claims(pool.clone(), now))
```

`PostgresJobStore::purges` deletes succeeded and cancelled jobs after the retention you pass. A finished recurring job keeps its
slot from running twice, so retain the kind of a job that recurs less often than that. Failed jobs stay. A suite
product passes `SUITE_JOB_TYPES` to `retain_kinds`.

A job that runs every few seconds leaves hundreds of thousands of rows in 30 days. Pass
a shorter retention for such a product, longer than the longest interval of your recurring jobs. Before 0.48 `purges`
took no argument and always kept 30 days.

### Database rights

The role that runs the purges needs SELECT and DELETE on every table in the list, and UPDATE on at least one
column of it. Most purges select their batch with `FOR UPDATE SKIP LOCKED`, and PostgreSQL asks for the UPDATE
right for that. The generated backend runs as the owner of its tables and has all three. A product with a
restricted runtime role grants the column:

```sql
GRANT UPDATE (received_at) ON platform_inbound_receipts TO app_runtime;
```

Three purges use more than the table they are named after:

- `data_subject_operations` also locks and deletes the jobs of the operation, so the role needs SELECT, DELETE
  and UPDATE on one column of `job_outbox`.
- `baukit_audit_entries` clears old payloads and moves the start of each chain. The role needs `UPDATE (payload)`
  on `baukit_audit_entries`, and SELECT and `UPDATE (anchor_seq, anchor_prev_hash)` on `baukit_audit_heads`. With a
  configured archive it also needs SELECT on `baukit_audit_archived_consents`.
- The tombstones of synced tables need SELECT and UPDATE on one column of `sync_revisions`, and SELECT, INSERT
  and UPDATE on `sync_purge_horizons`.

Put the grants in a migration. The chart runs migrations before it starts the new pods.

Without it the purge of that table fails on every run. The log has `permission denied for table`. In a worker
`maintenance_purges_total{outcome="failed"}` goes up, and without one the CronJob's Job fails. The test database of `baukit-test` grants its app role
every right by default and hides this. Create the role with `with_migration_grants_only()`.

## With a worker

Replace `RetentionJobHandler` with `WorkerJobHandler` from the generated worker crate and register
`handler.maintenance().recurring()`. The job type stays `retention.purge`, so a queued job runs with the new code.

The run includes the audit log. Remove `AuditMaintenanceJob` from the worker. Its queued job stays, because no
handler claims it any more. Delete it in each environment after the last old worker has stopped, because an old
worker queues the job again:

```sql
DELETE FROM job_outbox WHERE job_type = 'audit.maintenance' AND status = 'pending';
```

## Without a worker

1. Copy `backend/crates/<app>-bin/src/bin/purge.rs` and its `[[bin]]` entry. It replaces `platform-purge`.
2. Add the binary to the API image in `baukit.toml` and run `baukit generate dockerfile`:

   ```toml
   [backend.image]
   binaries = ["api", "purge", "migrate"]
   runtime_binaries = [{ stage = "api", binary = "purge" }]
   ```

3. Set `maintenance.enabled: true` in the chart values. The CronJob uses the API image and the database settings
   of the release. An older image has no `/app/purge`, and its run ends in a failed Job. So set the value in the
   overlay of an environment once that environment runs the new image.
   Its pod needs the egress rules that the migration job has for the database. Copy them to
   `maintenance.networkPolicy.additionalEgress`, unless `backing.postgres` sets them.
4. Remove your own CronJob for `platform-purge`.

Run it once by hand and read the report, which has one line per table:

```sh
kubectl create job purge-once --from=cronjob/<release>-maintenance
```

The binary exits with an error when a purge failed or when one has findings, such as a broken audit chain. Kubernetes
then retries the pod up to the Job's `backoffLimit` and marks the Job as failed. The next daily run still starts. The
other tables are purged in either case. Nothing scrapes the CronJob, so the reason is only in its log, in the lines
`purge failed` and `audit chain broken`.

## Keep a table

List a table whose rows stay in `baukit-check.toml`, with the reason:

```toml
[maintenance.unpurged-tables]
api_tokens = "Support looks up revoked tokens for as long as the account exists."
notes = "Installed clients before 2.0 cannot rebuild after a purge of tombstones."
```

The check fails for an entry without a reason and for one that is no longer needed. The template's
`scripts/quality-gate.sh` and `.github/workflows/ci.yml` run it. Add `maintenance` to the list of checks in a
gate of your own.
