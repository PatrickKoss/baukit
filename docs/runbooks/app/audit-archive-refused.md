# BaukitAuditArchiveRefused

## Meaning

The daily archive job found a store that does not belong to its database, and stopped. The newest
`audit_archive_refused_timestamp_seconds` is later than the newest `audit_archive_claimed_timestamp_seconds`. The job
neither archives nor deletes until a person has looked at it. It still verifies the archive.

Each archive store belongs to one database. The object `owner/database` holds the id of that database, and each run puts
one more object `owner/run-<number>` with a value that only it knows. A copy of the database, such as a restored backup, has
the same id but not the newest of these objects. An object `owner/closed-to-<number>` stays for good and says that the job may
have deleted the claims up to that number. A database whose last claim is one of them is an old copy. So only one of the two
can go on. Without that check, the copy could delete objects that hold the only copy of an audit entry.

## Impact

Nothing is lost. Due entries stay in the database, which grows, and expired objects stay in the store.

## First checks

The alert's own signal first, the time since the last refusal:

```promql triage id=archive-refused expect="> 0"
max(last_over_time(audit_archive_refused_timestamp_seconds{service="<service>", environment="<environment>"}[50h]))
```

The log of the worker names the store and the reason:

```logql
{service="<service>", environment="<environment>"} |= "audit_archive_refused"
```

What this database knows about its stores:

```sql
SELECT store, owner, bound, number, forgotten_to, origin, waits_until FROM baukit_audit_archive_owners ORDER BY store;
```

What the store holds:

```sh
aws s3api list-objects-v2 --bucket "$bucket" --prefix owner/ --query 'Contents[].[Key,LastModified]' --output text
aws s3 cp "s3://$bucket/owner/database" -
```

An object `owner/run-<number>` that is newer than the last run of this worker comes from another copy of the database.
So does an object `owner/closed-to-<number>` whose number is not below `number` in the row. The job deletes old claims, so it is
normal that the first numbers are missing.

## Fix

- The settings name the wrong bucket, or the credentials belong to another environment: correct them. The next daily run goes
  on. Never let two environments share a bucket.
- `another copy of this database made the next claim` or `another copy of this database went on for many claims`: find the other
  database. One of the next two entries fits.
- A test or staging database was restored from production and still has the production store in its settings: give it a
  bucket of its own under a new store id, and turn its worker off until then. Then check production. When production is the one that is
  refused, follow [After a restore](#after-a-restore) from step 2.
- Production was restored from a backup, and the old database went on for a while: follow
  [After a restore](#after-a-restore).
- `it lost the object owner/database`, and the bucket is empty: the bucket was emptied or replaced. Stop here and follow
  [BaukitAuditArchiveBroken](audit-archive-broken.md). The archived entries may be gone.
- `both archive stores are the same`: give the second store a bucket of its own.
- `replaces an object when its name is taken`: the store ignores the condition of the put, so it can't keep an archive. Use
  a store that refuses a put on a taken name.

### After a restore

Use these steps for each database that was restored from a backup or copied and that has an archive.

1. Stop the old database, its workers and any writer outside the chart, such as a script or a product CronJob, for good. Nobody may start them again with the production stores.
2. List the objects that no segment of the restored database knows. The old database stored them after the backup, and nothing
   else deletes them. List the bucket first and the rows second, or the objects of a run in between look unknown. Repeat it
   for each bucket:

   ```sh
   export LC_ALL=C
   aws s3api list-objects-v2 --bucket "$bucket" --query 'Contents[].Key' --output text \
     | tr '\t' '\n' | grep -v '^owner/' | sort > in-bucket.txt
   psql "$DATABASE_URL" -XAt -v ON_ERROR_STOP=1 \
     -c 'SELECT id FROM baukit_audit_archive_segments' | sort -u > with-row.txt
   cut -d/ -f2 in-bucket.txt | sort -u | comm -23 - with-row.txt > without-row.txt
   grep -F -f without-row.txt in-bucket.txt > unknown-objects.txt
   ```

   `with-row.txt` must not be empty when the archive had segments before the backup. An empty file there means that the query
   went to the wrong database, and every object would look unknown.
3. These objects hold audit entries that the old database had already deleted. When the backup is older than that run, the
   entries are in the restored database again, and the job archives them again. Check that for the first and the last of
   them. Keep the objects when an entry is missing, and record it in the incident log. Otherwise delete them:

   ```sh
   while read -r key; do aws s3api delete-object --bucket "$bucket" --key "$key"; done < unknown-objects.txt
   ```

4. Repeat every erasure that was confirmed after the time of the backup. The restored database has these accounts, their
   activity and the keys of their archived activity again. The erasure requests are in the log of the old database, in the
   support inbox and at the identity provider.
5. Let the restored database take over the stores, but only when the job is refused. Stop the worker and any writer outside the chart, such as a script or a product CronJob, delete all objects
   below `owner/` in each bucket, and then the rows of the claims:

   ```sh
   aws s3 rm "s3://$bucket/owner/" --recursive
   ```

   ```sql
   DELETE FROM baukit_audit_archive_owners;
   ```

   Start the worker. The next run binds the stores to this database and goes on.

A restored database that the store does not refuse waits 36 hours before it writes or deletes. The log says
`the archive waits because the database moved or was restored` with the time, and the runs count as `waiting`. That is your time
for step 1. The same wait follows a failover to a replica, and then you have nothing to do. A copy of the volume of the same database server that starts within that server's daily run looks like the
original. The job can't tell the two apart until one of them has claimed the store, so never start such a copy with the
settings of production.

## Escalation

Page the platform team at once when two databases ran against one bucket. Tell the security owner when a bucket was emptied
or an object below `owner/` changed and nobody knows why.
