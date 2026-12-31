# Archive old audit entries

The audit log and the activity feed grow with every sign-in and every change. The archive job moves entries older than about 3
months from PostgreSQL to an S3 bucket, checks them there and deletes them when their period ends. It is off until your
worker opens an archive. Without one, all entries stay in PostgreSQL until they expire, and the daily purge deletes them.

The archive needs a worker. [Privacy](privacy.md#entries-in-the-audit-archive) says how long each kind of entry stays and what
to tell your users.

## Prepare the bucket

Give each environment a bucket of its own. One bucket belongs to one database, and the job refuses the bucket of another one.

The access key of the job needs these rights and no others:

| Right | On |
|---|---|
| `s3:ListBucket` | the bucket |
| `s3:PutObject`, `s3:GetObject`, `s3:DeleteObject` | its objects |

- The store must support `If-None-Match: *` on `PutObject`. The job tests that at the start of a run and stops when
  the store replaces an object. Before you use a new kind of store, run `check_archive_store_conformance` against it.
- Leave versioning off, or add a lifecycle rule that removes old versions. The days of that rule count on top of the retention
  period.
- Add no rule that expires current objects. The job deletes them itself, and an object that is missing too early raises
  `BaukitAuditArchiveBroken`.
- The key pair has to be long-lived. The store takes no session token and reads no credentials from the environment or a
  metadata service.

After the move the bucket holds the only copy of an entry. A backup of the database does not contain it.

### A second copy for billing entries

Billing entries leave PostgreSQL only when you configure two stores. With one store they stay in the database for their
10 years, and everything else is archived.

With two stores, the job writes every object to both and reads both back before it deletes a row. Put the second
bucket at another provider or in another account, so one mistake cannot empty both.

Think twice before you lock the second bucket with Object Lock. It gets all entries, not only the billing ones. A default
lock of 10 years on the bucket therefore also keeps consents, sign-ins and sealed activity for 10 years, the store refuses their deletion, and
`BaukitAuditArchiveExpiredHeld` fires. Baukit sets no lock of its own and has no option for one. Keep a lock on the whole
bucket shorter than the shortest period in your policy.

## Give the job its own login

The job deletes audit entries, so do not run it with the login `<app>_app` of the API. Create a second login,
here `archive_login`. On a dedicated cluster, add it to `managed.roles` in
`backing/postgres-dedicated/postgres.yaml` next to `<app>_app`. It needs `CONNECT` on the database, `USAGE` on the
schema and the grants in [the README of baukit-audit](../../rust/crates/baukit-audit/README.md#the-purge-and-expiry).
Put the grants into a migration. The login must exist before that migration runs, also in Compose and in tests.

No other login may write the tables of the archive. The template revokes these rights from `<app>_app`, and
[`baukit check security`](cli.md) reports a login that has them through a grant on all tables. `<app>_app` keeps
`SELECT`, which erasures and the purge need.

## Turn it on in an existing product

1. Check that the migrations include `baukit_audit_archive`. Products with sign-in get it from the template. Otherwise copy
   `0004_baukit_audit_archive.sql` of `baukit-audit`, and revoke `INSERT`, `UPDATE`, `DELETE` and `TRUNCATE` on its five tables from
   `<app>_app` in the same migration.
2. To archive the activity feed too, copy `0005_baukit_activity_archive.sql` after it. It needs the table of data keys
   from `baukit-credential-vault`, which products with sign-in have.
3. Create the bucket, the key pair and the login. Store the key pair and the password in a
   [SOPS file](deploying.md#secrets-with-sops) and mount it only in the worker with `worker.existingSecretRefs`.
4. Allow the worker to reach the bucket with `worker.networkPolicy.additionalEgress` in the chart values.
5. Add `baukit-archive-s3` and the feature `archive-job` of `baukit-audit` to the worker, and register the job as shown below.
6. Add the bucket to `data-inventory.toml`, as [Privacy](privacy.md#what-the-record-of-processing-needs) shows.
7. Deploy to testing first. Look for `audit_archive_runs_total{result="completed"}` the next day.

```rust,ignore
let stores = ArchiveStores::One(NamedStore {
    id: StoreId::new("archive-eu-1")?,
    store: S3ArchiveStore::new(&s3_config)?,
});
let chains = AuditArchive::open(archive_pool.clone(), stores.clone(), &retention_policy).await?;
let feeds = ActivityArchive::open(archive_pool, stores, data_keys).await?;
let archive_job = AuditArchiveJob::new(chains, job_store)?.with_activity(feeds);
archive_job.enqueue_initial(now).await?;
```

`archive_pool` connects as `archive_login`. `job_store` keeps the login of the worker. Pass the same `RetentionPolicy` here
and to the purge. Register `archive_job` as a handler and `archive_job.recurring()` with `WorkerRunner::with_recurring`. Leave out
`with_activity` when you archive only the audit log. When you archive the feed, also give `ActivityFeedKeyRows` to the
[rotation of the data keys](../../rust/crates/baukit-credential-vault/README.md), or an old key can never be deleted.

`open` fails at startup when a migration or a right is missing, or when a period in the policy is 99 days or shorter. The
error names it.

The first runs work through the backlog. A run that has no time left goes on a second later, up to 48 times a day. The rest
follows the next day. `BaukitAuditArchiveOverdue` can fire until the oldest entry in PostgreSQL is younger than 106 days.

## Let users ask for archived activity

With the archive on, the page Activity ends after 92 days. Users can ask for older entries of their own feed. A job collects
them, and the result stays readable for 7 days. The template does not turn this on.

1. Copy `0006_baukit_activity_requests.sql` of `baukit-audit` after `0005_baukit_activity_archive.sql`. Add the grants for the
   API, the worker and the purge from
   [the README of baukit-audit](../../rust/crates/baukit-audit/README.md#requests-for-archived-activity) to the same migration.
2. Register `ActivityRequestJob` in the worker that has the archive, and give it a notice that names no entry and no period:
   "Your activity is ready. Open the app to read it."
3. Merge `activity_request_purges` into the maintenance run. It deletes results after 7 days and requests after 30.
4. Mount `activity_archive_routes` inside the rate limiter, with `Access::SessionOnly` in the access table.
   [The README of baukit-data-subject](../../rust/crates/baukit-data-subject/README.md#archived-activity) lists the
   routes and their errors.
5. Set `archive: true` in `src/activity/options.ts` of the web and the mobile app. The page then says that older entries are
   archived, takes a period of up to 400 days and shows the requests with their results. When you change the page, run the browser
   test `e2e/tests/activity-archive.spec.ts`. It skips itself while the option is off.
6. Classify `baukit_activity_requests` and `baukit_activity_request_parts` in `data-inventory.toml`.

A request needs a sign-in of the last 15 minutes. With OIDC the page asks the provider for a new one and keeps the chosen
period. The clients for Clerk and WorkOS cannot ask for a new sign-in while a session is open, so there the person signs out and
in again. A Clerk session token has no sign-in time until you set `CLERK_SIGN_IN_TIME_CLAIM`, and without it the API refuses
every request.

## Settings

You set these in code. Baukit has no config keys for them.

| Setting | Default | Meaning |
|---|---|---|
| `S3ArchiveConfig::endpoint` | none | scheme, host and port, without a path. The bucket goes into the path of each request |
| `S3ArchiveConfig::region`, `bucket`, `credentials` | none | as your provider names them |
| `StoreId` | none | your name for the bucket, 1 to 32 characters from `a-z`, `0-9` and `-`. The database records it, so keep it when the address changes |
| `ArchiveStores` | none | `One`, or `Two` for a second copy and billing entries |
| `RetentionPolicy` | see [Privacy](privacy.md#entries-in-the-audit-archive) | `with_days` changes a period, except the one of billing |
| `S3ArchiveStore::with_egress_options` | 60 seconds, 64 MiB | time limit of a request, largest object, private CA |

These values are fixed:

| Value | Meaning |
|---|---|
| 92 days | the age up to which an entry always stays in PostgreSQL |
| 99 days | the age of the oldest entry at which a chain or the feed is archived |
| 7 days | the longest period in one segment |
| once a day | how often the job runs |
| 10 minutes | the time that the worker must allow for a run, the default `job_timeout` |
| 36 hours | the wait after the database moved |

## Restore a database

Stop the old database and its workers for good before the worker of the restored one starts. Then follow
[After a restore](../runbooks/app/audit-archive-refused.md#after-a-restore) in the runbook. It lists the objects that the
restored database does not know, repeats the erasures since the backup and lets the database take over the bucket.

The job notices that the database moved and waits 36 hours before it writes or deletes. The same wait follows a failover to
a replica, because PostgreSQL then starts a new timeline. After a failover you have nothing to do. The runs count as `waiting`, and
the job goes on by itself.

Never start a copy of production with the bucket of production in its settings. Give a staging copy a bucket and a
`StoreId` of its own.

## Turn it off

The daily purge deletes no entries of an archived chain, also when the job no longer runs. Keep the job until its last
segment has expired. The same holds for one of two stores: while a store is missing from the settings, the job
deletes none of the segments that have a copy in it, and they stay past their period.

## Reference

- [baukit-audit](../../rust/crates/baukit-audit/README.md#the-archive-of-the-chains): how a run works, its limits and its metrics.
- [baukit-archive-s3](../../rust/crates/baukit-archive-s3/README.md): time limits and errors of the S3 store.
- Runbooks: [broken](../runbooks/app/audit-archive-broken.md), [expired entries held](../runbooks/app/audit-archive-expired-held.md),
  [overdue](../runbooks/app/audit-archive-overdue.md), [refused](../runbooks/app/audit-archive-refused.md) and
  [stale](../runbooks/app/audit-archive-stale.md).
- [Threat model](../threat-model.md): the threats to the bucket, with their controls and tests.
