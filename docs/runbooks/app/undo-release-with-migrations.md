# Undo a release with migrations

## Meaning

A release that applied migrations is live or half live, and you want the images of the release before it. No alert
leads here. You go back through Git, and the migrations stay applied, because they are forward only.

The old migrate image doesn't have the new migration files. sqlx finds a version in `_sqlx_migrations` that the image
doesn't know, and the Job stops with `Error: VersionMissing(<number>)`. The Job runs before every upgrade, so Helm
changes nothing until you turn it off.

## Impact

The old API and the old worker run on the new schema. That works only when the old code can use it. A new table, a new
column that is nullable or has a default, and a new index are safe. A dropped or renamed column or table, a new
`NOT NULL` column without a default, a stricter constraint and rows in a new format are not.

## First checks

How many processes run each build. More than one `commit` means that the old and the new release run side by side:

```promql triage id=running-commits
count by (version, commit) (build_info{service="<service>", environment="<environment>"})
```

What the cluster runs, and why the last upgrade failed:

```sh
flux -n <namespace> get helmrelease <app>
kubectl -n <namespace> get deployment -o custom-columns='NAME:.metadata.name,IMAGE:.spec.template.spec.containers[*].image'
kubectl -n <namespace> logs job/<app>-migrate
```

The Job is gone when it succeeded, and a failed one goes after `migration.ttlSecondsAfterFinished`.

Which migrations the release applied:

```sql
SELECT version, description, installed_on FROM _sqlx_migrations ORDER BY version DESC LIMIT 10;
```

A highest version that the old release also has means that no migration ran. Then revert the tags and the settings and
skip the rest of this page.

Read each file that the release added. `<old>` and `<new>` are the commits the two images were built from:

```sh
git diff <old> <new> -- backend/migrations
```

## Fix

If the old code can't use the new schema, don't go back. Fix the new release and ship it as the next one. A restore of
the database loses every write since the backup, so it is not a way to undo a release.

1. Revert the commit with the image tags and the commit with the settings of the release, without pushing. Leave the
   chart version. [Going back](../../migrations/release-order.md#going-back) says why these belong together.
2. Turn the migrate Job off in `deploy/gitops/<environment>/environment.yaml`, in the same push:

   ```yaml
   spec:
     values:
       migration:
         enabled: false
   ```

   If a seed Job runs in this environment and calls the migrator, set `seed.enabled: false` too.
3. Push, and wait until the HelmRelease is ready. The worker changes at once. The API goes through the canary again.

   ```sh
   flux -n <namespace> get helmrelease <app> --watch
   kubectl -n <namespace> get canary <app>-api
   ```

   If you pushed the tags without step 2, the HelmRelease shows a failed pre-upgrade hook. Push step 2 now.
4. Keep the migration files in the branch, also when you revert the code. An image without them stops with the same
   `VersionMissing`. An applied file must not change either, or the Job stops with `VersionMismatch`. To undo a schema
   change, add a new migration.
5. Remove both values in the push that brings the next release. While `migration.enabled` is `false`, no migration
   runs, and a new image starts on a schema without its tables. Check afterwards that the query above lists the new
   version.

## Escalation

Escalate to the owner of the product's database when the old code can't use the new schema and a fix takes longer than
the outage may last.
